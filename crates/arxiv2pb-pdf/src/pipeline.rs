//! Metadata assembly, optional online arXiv HTML upgrade, and local PDF-to-EPUB writer.

use std::collections::HashSet;
use std::fs;
use std::io::{BufWriter, Write as _};
use std::path::{Path, PathBuf};

use arxiv2pb_core::{
    ArxivId, ConvertOptions, DocumentId, HtmlRootMode, HtmlSource, LOCAL_BASE_SENTINEL,
    LocalDocKind, PaperMeta, convert_html_to_epub, convert_html_to_epub_with_mode,
};
use arxiv2pb_net::{FetchedPaper, HttpFigureFetcher, SafeHttpClient, fetch_paper};
use tracing::{info, warn};
use unpdf::Metadata;

use crate::extract::{ExtractedPdf, MapFigureFetcher};
use crate::read::{
    allocate_unique_path, cleanup_io, commit_temp, create_temp_sibling, refuse_symlink_or_dir,
};

pub(crate) struct MetaOverrides<'a> {
    pub(crate) title: Option<&'a str>,
    pub(crate) authors: &'a [String],
    pub(crate) published: Option<&'a str>,
}

pub(crate) fn build_pdf_meta(
    stem: &str,
    pdf_bytes: &[u8],
    metadata: &Metadata,
    overrides: &MetaOverrides<'_>,
) -> PaperMeta {
    let title = non_empty(overrides.title)
        .or_else(|| non_empty(metadata.title.as_deref()))
        .unwrap_or_else(|| stem.to_owned());
    let authors = if overrides.authors.is_empty() {
        split_authors(metadata.author.as_deref())
    } else {
        overrides
            .authors
            .iter()
            .filter_map(|a| non_empty(Some(a.as_str())))
            .collect()
    };
    let published = non_empty(overrides.published).or_else(|| {
        metadata.created.as_ref().and_then(|ts| {
            let s = ts.to_string();
            (s.len() >= 10 && s.is_char_boundary(10)).then(|| s[..10].to_owned())
        })
    });
    PaperMeta {
        id: DocumentId::local(stem, LocalDocKind::Pdf, pdf_bytes),
        title,
        authors,
        abstract_text: non_empty(metadata.subject.as_deref()).unwrap_or_default(),
        published,
        primary_category: None,
    }
}

fn non_empty(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn split_authors(raw: Option<&str>) -> Vec<String> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Vec::new();
    };
    let sep = if s.contains(';') { ';' } else { ',' };
    s.split(sep)
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

pub(crate) fn try_convert_online(
    client: &SafeHttpClient,
    id: &ArxivId,
    out_dir: &Path,
    options: &ConvertOptions,
    used_paths: &mut HashSet<PathBuf>,
) -> Option<PathBuf> {
    let (meta, fetched) = match fetch_paper(client, id, false) {
        Ok(res) => res,
        Err(err) => {
            warn!(%id, err = %err, "online arXiv HTML fetch failed; falling back to local PDF");
            return None;
        }
    };
    let FetchedPaper::Html {
        source,
        final_url,
        bytes,
    } = fetched
    else {
        return None;
    };
    let epub_path = allocate_unique_path(out_dir, &meta, &meta.id, "epub", used_paths);
    match write_online_epub(
        client, &meta, source, &final_url, &bytes, out_dir, &epub_path, options,
    ) {
        Ok(()) => Some(epub_path),
        Err(err) => {
            warn!(%id, err = %err, "online HTML conversion failed; falling back to local PDF");
            None
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn write_online_epub(
    client: &SafeHttpClient,
    meta: &PaperMeta,
    source: HtmlSource,
    final_url: &str,
    bytes: &[u8],
    out_dir: &Path,
    epub_path: &Path,
    options: &ConvertOptions,
) -> Result<(), String> {
    refuse_symlink_or_dir(epub_path)?;
    let (tmp_path, file) = create_temp_sibling(out_dir, "epub")?;
    let mut writer = BufWriter::new(file);
    let fig_fetcher = HttpFigureFetcher::new(client);
    let stats = match convert_html_to_epub(
        meta,
        source,
        final_url,
        bytes,
        &fig_fetcher,
        options,
        &mut writer,
    ) {
        Ok(stats) => stats,
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            return Err(err.to_string());
        }
    };
    writer
        .flush()
        .map_err(|e| cleanup_io(&tmp_path, format!("flush {}: {e}", tmp_path.display())))?;
    drop(writer);
    commit_temp(&tmp_path, epub_path)?;
    info!(
        id = %meta.id,
        source = source.label(),
        eq = stats.math_rendered,
        fig = stats.figures_embedded,
        "wrote EPUB from online LaTeXML HTML"
    );
    Ok(())
}

pub(crate) fn convert_local_pdf(
    meta: &PaperMeta,
    extracted: ExtractedPdf,
    out_dir: &Path,
    options: &ConvertOptions,
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, String> {
    let epub_path = allocate_unique_path(out_dir, meta, &meta.id, "epub", used_paths);
    refuse_symlink_or_dir(&epub_path)?;
    let (tmp_path, file) = create_temp_sibling(out_dir, "epub")?;
    let mut writer = BufWriter::new(file);
    let fetcher = MapFigureFetcher::new(extracted.images);
    match convert_html_to_epub_with_mode(
        meta,
        HtmlSource::LocalPdf,
        LOCAL_BASE_SENTINEL,
        extracted.html.as_bytes(),
        &fetcher,
        options,
        HtmlRootMode::ArticleOrBody,
        &mut writer,
    ) {
        Ok(stats) => {
            writer
                .flush()
                .map_err(|e| cleanup_io(&tmp_path, format!("flush {}: {e}", tmp_path.display())))?;
            drop(writer);
            commit_temp(&tmp_path, &epub_path)?;
            info!(
                id = %meta.id,
                pages = extracted.page_count,
                fig = stats.figures_embedded,
                chapters = stats.chapters,
                bytes = stats.epub_bytes,
                "wrote EPUB from local PDF"
            );
            Ok(epub_path)
        }
        Err(err) => {
            drop(writer);
            let _ = fs::remove_file(&tmp_path);
            Err(format!("{}: EPUB conversion failed: {err}", meta.id))
        }
    }
}
