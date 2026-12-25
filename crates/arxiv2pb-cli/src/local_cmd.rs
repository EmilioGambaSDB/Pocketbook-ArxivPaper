//! `convert-file` subcommand handler for local `.html`/`.htm`/`.pdf` documents.

use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use arxiv2pb_core::{
    ConvertError, ConvertOptions, DocumentId, HtmlRootMode, HtmlSource, LOCAL_BASE_SENTINEL,
    Limits, LocalDocKind, PaperMeta, convert_html_to_epub_with_mode, extract_html_meta,
};
use arxiv2pb_net::{PublicImageFetcher, SafeHttpClient, send_files};
use tracing::{error, info};

use crate::cli::ConvertArgs;
use crate::envfile::{ConfigError, EnvMap};
use crate::local_fig::HybridFigureFetcher;
use crate::output::{
    FailKind, FileReadErr, PaperError, allocate_unique_path, cleanup_io, commit_temp,
    create_temp_sibling, ensure_out_dir, read_verified_file_bounded, refuse_symlink_or_dir,
};
use crate::pdf_exec::{has_pdf_magic, run_pdf_sibling};

pub(crate) struct LocalConvertArgs<'a> {
    pub(crate) files: &'a [PathBuf],
    pub(crate) title: Option<&'a str>,
    pub(crate) authors: &'a [String],
    pub(crate) published: Option<&'a str>,
    pub(crate) root_mode: HtmlRootMode,
    pub(crate) offline: bool,
    pub(crate) online: bool,
    pub(crate) send: bool,
    pub(crate) opts: &'a ConvertArgs,
}

struct ConvertCtx<'a> {
    client: Option<&'a SafeHttpClient>,
    options: &'a ConvertOptions,
    verbose: bool,
}

pub(crate) fn cmd_convert_file(
    env: &EnvMap,
    local: &LocalConvertArgs<'_>,
    verbose: bool,
) -> Result<u8, ConfigError> {
    if local.files.is_empty() {
        return Err(ConfigError("No input files given".to_owned()));
    }
    let has_override =
        local.title.is_some() || !local.authors.is_empty() || local.published.is_some();
    if local.files.len() > 1 && has_override {
        return Err(ConfigError(
            "--title, --author, and --published require a single input file".to_owned(),
        ));
    }
    let options = local.opts.to_options()?;
    let smtp = local.send.then(|| env.smtp_config()).transpose()?;
    ensure_out_dir(&local.opts.output)?;

    let client = (!local.offline).then(SafeHttpClient::new);
    let ctx = ConvertCtx {
        client: client.as_ref(),
        options: &options,
        verbose,
    };
    let (mut produced, mut used_paths, mut failures) = (Vec::new(), HashSet::new(), 0u32);
    for path in local.files {
        match convert_one(path, local, &ctx, &mut used_paths) {
            Ok(Some(out_path)) => {
                println!("{}", out_path.display());
                produced.push(out_path);
            }
            Ok(None) => {}
            Err(err) => {
                error!("{}", err.message);
                failures += 1;
            }
        }
    }
    if let Some(cfg) = smtp.as_ref()
        && !produced.is_empty()
        && let Err(err) = send_files(&produced, cfg)
    {
        error!("SMTP delivery failed: {err}");
        return Ok(1);
    }
    Ok(u8::from(failures > 0))
}

fn convert_one(
    path: &Path,
    local: &LocalConvertArgs<'_>,
    ctx: &ConvertCtx<'_>,
    used_paths: &mut HashSet<PathBuf>,
) -> Result<Option<PathBuf>, PaperError> {
    let lmeta = stat_regular_input(path)?;
    let label = path.display().to_string();
    if has_ext(path, &["pdf"]) || has_pdf_magic(path, &lmeta, &label)? {
        run_pdf_sibling(path, local, ctx.verbose)?;
        return Ok(None);
    }
    if !has_ext(path, &["html", "htm"]) {
        return Err(permanent(format!(
            "{label}: unsupported file extension (expected .html, .htm, or .pdf)"
        )));
    }
    let bytes = read_verified_file_bounded(path, &lmeta, Limits::MAX_HTML_BYTES, &label)
        .map_err(map_read_err)?;
    if bytes.starts_with(b"%PDF-") {
        run_pdf_sibling(path, local, ctx.verbose)?;
        return Ok(None);
    }
    let meta = build_local_meta(path, &bytes, local);
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let fetcher = HybridFigureFetcher::new(parent, ctx.client.map(PublicImageFetcher::new))
        .map_err(|e| PaperError::transient(format!("{label}: base dir error: {e}")))?;
    let render_ctx = (ctx.options, local.root_mode);
    write_local_epub(
        &meta,
        &bytes,
        &fetcher,
        &local.opts.output,
        render_ctx,
        used_paths,
    )
    .map(Some)
}

fn stat_regular_input(path: &Path) -> Result<fs::Metadata, PaperError> {
    let label = path.display();
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| permanent(format!("{label}: failed to stat input file: {e}")))?;
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(permanent(format!(
            "{label}: refusing non-regular or symlinked input file"
        )));
    }
    Ok(lmeta)
}

fn build_local_meta(path: &Path, bytes: &[u8], local: &LocalConvertArgs<'_>) -> PaperMeta {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("document");
    let extracted = extract_html_meta(bytes);
    let trim_opt = |s: &str| (!s.trim().is_empty()).then(|| s.trim().to_owned());
    let title = local
        .title
        .and_then(trim_opt)
        .or(extracted.title)
        .unwrap_or_else(|| stem.to_owned());
    let authors = if local.authors.is_empty() {
        extracted.authors
    } else {
        local.authors.iter().filter_map(|a| trim_opt(a)).collect()
    };
    PaperMeta {
        id: DocumentId::local(stem, LocalDocKind::Html, bytes),
        title,
        authors,
        abstract_text: extracted.abstract_text.unwrap_or_default(),
        published: local.published.and_then(trim_opt).or(extracted.published),
        primary_category: None,
    }
}

fn write_local_epub(
    meta: &PaperMeta,
    bytes: &[u8],
    fetcher: &HybridFigureFetcher<'_>,
    out_dir: &Path,
    (options, root_mode): (&ConvertOptions, HtmlRootMode),
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, PaperError> {
    let epub_path = allocate_unique_path(out_dir, meta, &meta.id, "epub", used_paths);
    refuse_symlink_or_dir(&epub_path)?;
    let (tmp_path, file) = create_temp_sibling(out_dir, "epub")?;
    let mut writer = BufWriter::new(file);
    match convert_html_to_epub_with_mode(
        meta,
        HtmlSource::LocalHtml,
        LOCAL_BASE_SENTINEL,
        bytes,
        fetcher,
        options,
        root_mode,
        &mut writer,
    ) {
        Ok(stats) => {
            writer
                .flush()
                .map_err(|e| cleanup_io(&tmp_path, format!("flush {}: {e}", tmp_path.display())))?;
            drop(writer);
            commit_temp(&tmp_path, &epub_path)?;
            let name = epub_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("paper.epub");
            info!(
                "{}: wrote {name} ({} eq, {} fig, {} blocked, {} fallback)",
                meta.id,
                stats.math_rendered,
                stats.figures_embedded,
                stats.figures_blocked,
                stats.math_failed,
            );
            Ok(epub_path)
        }
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            let msg = format!("{}: EPUB conversion failed: {err}", meta.id);
            Err(if matches!(err, ConvertError::Io(_)) {
                PaperError::transient(msg)
            } else {
                permanent(msg)
            })
        }
    }
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|want| e.eq_ignore_ascii_case(want)))
}

pub(crate) fn map_read_err(err: FileReadErr) -> PaperError {
    match err {
        FileReadErr::Changed(msg) => PaperError::transient(msg),
        FileReadErr::Failed(msg) => permanent(msg),
    }
}

pub(crate) fn permanent(message: String) -> PaperError {
    PaperError {
        kind: FailKind::Permanent,
        message,
    }
}
