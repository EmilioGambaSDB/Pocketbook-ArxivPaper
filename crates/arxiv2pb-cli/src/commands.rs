//! `convert` and `send` subcommand handlers plus shared paper conversion pipeline.

use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use arxiv2pb_core::{
    ArxivId, ConvertError, ConvertOptions, DocumentId, HtmlSource, PaperMeta, convert_html_to_epub,
};
use arxiv2pb_net::{
    FetchedPaper, HttpFigureFetcher, SafeHttpClient, fetch_paper, fetch_pdf, send_files,
};
use tracing::{error, info, warn};

use crate::cli::ConvertArgs;
use crate::envfile::{ConfigError, EnvMap};
use crate::output::{
    FailKind, PaperError, allocate_unique_path, classify_net_error, cleanup_io, commit_temp,
    create_temp_sibling, ensure_out_dir, refuse_symlink_or_dir, write_pdf,
};

pub(crate) fn cmd_convert(
    env: &EnvMap,
    papers: &[String],
    send: bool,
    args: &ConvertArgs,
) -> Result<u8, ConfigError> {
    let refs = split_paper_refs(papers);
    if refs.is_empty() {
        return Err(ConfigError("No papers given".to_owned()));
    }
    let options = args.to_options()?;
    let smtp = if send { Some(env.smtp_config()?) } else { None };
    ensure_out_dir(&args.output)?;
    let client = SafeHttpClient::new();
    let mut produced = Vec::new();
    let mut used_paths = HashSet::new();
    let mut failures = 0u32;

    for raw_ref in &refs {
        let id = match ArxivId::parse(raw_ref) {
            Ok(id) => id,
            Err(err) => {
                error!("{err}");
                failures += 1;
                continue;
            }
        };
        match convert_one_paper(
            &client,
            &id,
            &args.output,
            &options,
            !args.no_pdf,
            &mut used_paths,
        ) {
            Ok(path) => {
                println!("{}", path.display());
                produced.push(path);
            }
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

pub(crate) fn cmd_send(env: &EnvMap, files: &[PathBuf]) -> Result<u8, ConfigError> {
    let cfg = env.smtp_config()?;
    if let Err(err) = send_files(files, &cfg) {
        error!("SMTP delivery failed: {err}");
        return Ok(1);
    }
    Ok(0)
}

pub(crate) fn convert_one_paper(
    client: &SafeHttpClient,
    id: &ArxivId,
    out_dir: &Path,
    options: &ConvertOptions,
    allow_pdf: bool,
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, PaperError> {
    let (meta, fetched) = fetch_paper(client, id, allow_pdf).map_err(|e| PaperError {
        kind: classify_net_error(&e),
        message: format!("{id}: fetch failed: {e}"),
    })?;
    info!("{id}: {}", meta.title);

    match fetched {
        FetchedPaper::Pdf { bytes } => {
            warn!("{id}: no HTML version on arXiv or ar5iv, falling back to PDF");
            let doc_id = DocumentId::Arxiv(id.clone());
            write_pdf(&meta, &doc_id, out_dir, &bytes, used_paths)
        }
        FetchedPaper::Html {
            source,
            final_url,
            bytes,
        } => {
            let payload = HtmlPayload {
                meta: &meta,
                id,
                source,
                final_url: &final_url,
                bytes: &bytes,
            };
            write_html_or_fallback(client, &payload, out_dir, options, allow_pdf, used_paths)
        }
    }
}

struct HtmlPayload<'a> {
    meta: &'a PaperMeta,
    id: &'a ArxivId,
    source: HtmlSource,
    final_url: &'a str,
    bytes: &'a [u8],
}

fn write_html_or_fallback(
    client: &SafeHttpClient,
    payload: &HtmlPayload<'_>,
    out_dir: &Path,
    options: &ConvertOptions,
    allow_pdf: bool,
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, PaperError> {
    let doc_id = DocumentId::Arxiv(payload.id.clone());
    let epub_path = allocate_unique_path(out_dir, payload.meta, &doc_id, "epub", used_paths);
    refuse_symlink_or_dir(&epub_path)?;
    let (tmp_path, file) = create_temp_sibling(out_dir, "epub")?;
    let fig_fetcher = HttpFigureFetcher::new(client);
    let mut writer = BufWriter::new(file);
    match convert_html_to_epub(
        payload.meta,
        payload.source,
        payload.final_url,
        payload.bytes,
        &fig_fetcher,
        options,
        &mut writer,
    ) {
        Ok(stats) => {
            writer
                .flush()
                .map_err(|e| cleanup_io(&tmp_path, format!("flush {}: {e}", tmp_path.display())))?;
            drop(writer);
            commit_temp(&tmp_path, &epub_path)?;
            info!(
                "{}: wrote {} from {} ({} equations, {} figures, {} fallback TeX)",
                payload.id,
                epub_path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("paper.epub"),
                payload.source.label(),
                stats.math_rendered,
                stats.figures_embedded,
                stats.math_failed,
            );
            Ok(epub_path)
        }
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            if !allow_pdf {
                let kind = if matches!(err, ConvertError::Io(_)) {
                    FailKind::Transient
                } else {
                    FailKind::Permanent
                };
                return Err(PaperError {
                    kind,
                    message: format!("{}: EPUB conversion failed: {err}", payload.id),
                });
            }
            warn!(
                "{}: EPUB conversion failed ({err}), falling back to PDF",
                payload.id
            );
            let pdf = fetch_pdf(client, payload.id).map_err(|e| PaperError {
                kind: classify_net_error(&e),
                message: format!("{}: PDF fallback failed: {e}", payload.id),
            })?;
            write_pdf(payload.meta, &doc_id, out_dir, &pdf, used_paths)
        }
    }
}

fn split_paper_refs(inputs: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for tok in inputs
        .iter()
        .flat_map(|raw| raw.split(|c: char| c == ',' || c.is_whitespace()))
        .filter(|tok| !tok.is_empty())
    {
        let is_cat_suffix = tok
            .strip_prefix('[')
            .and_then(|t| t.strip_suffix(']'))
            .is_some_and(|inner| !inner.is_empty() && !inner.contains(['[', ']']));
        if is_cat_suffix
            && let Some(prev) = out.last_mut()
            && !prev.ends_with(']')
        {
            prev.push(' ');
            prev.push_str(tok);
            continue;
        }
        out.push(tok.to_owned());
    }
    out
}
