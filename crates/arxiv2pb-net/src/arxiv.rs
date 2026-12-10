//! Concurrent arXiv Atom metadata + HTML/ar5iv/PDF fetcher and 4-thread streaming figure pool.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use arxiv2pb_core::{ArxivId, FigureFetchError, FigureFetcher, HtmlSource, Limits, PaperMeta};
use tracing::{debug, warn};

use crate::policy::{NetError, SafeHttpClient};

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const ARXIV_NS: &str = "http://arxiv.org/schemas/atom";

/// Endpoint roots for arXiv metadata, HTML, ar5iv, and PDF retrieval.
#[derive(Debug, Clone)]
pub struct ArxivEndpoints {
    pub api_query_base: String,
    pub arxiv_html_base: String,
    pub ar5iv_html_base: String,
    pub arxiv_pdf_base: String,
}

impl Default for ArxivEndpoints {
    fn default() -> Self {
        Self {
            api_query_base: "https://export.arxiv.org/api/query".to_owned(),
            arxiv_html_base: "https://arxiv.org/html".to_owned(),
            ar5iv_html_base: "https://ar5iv.labs.arxiv.org/html".to_owned(),
            arxiv_pdf_base: "https://arxiv.org/pdf".to_owned(),
        }
    }
}

impl ArxivEndpoints {
    #[cfg(feature = "test-loopback")]
    #[must_use]
    pub fn loopback_for_test(base: &str) -> Self {
        let base = base.trim_end_matches('/');
        Self {
            api_query_base: format!("{base}/api/query"),
            arxiv_html_base: format!("{base}/html"),
            ar5iv_html_base: format!("{base}/ar5iv/html"),
            arxiv_pdf_base: format!("{base}/pdf"),
        }
    }
}

/// Full text fetched from arXiv HTML, ar5iv, or original PDF fallback.
#[derive(Debug, Clone)]
pub enum FetchedPaper {
    Html {
        source: HtmlSource,
        final_url: String,
        bytes: Vec<u8>,
    },
    Pdf {
        bytes: Vec<u8>,
    },
}

/// Fetches paper metadata and full text concurrently using production arXiv/ar5iv endpoints.
pub fn fetch_paper(
    client: &SafeHttpClient,
    id: &ArxivId,
    allow_pdf: bool,
) -> Result<(PaperMeta, FetchedPaper), NetError> {
    fetch_paper_with_endpoints(client, &ArxivEndpoints::default(), id, allow_pdf)
}

/// Fetches paper metadata and full text concurrently against `endpoints`.
pub fn fetch_paper_with_endpoints(
    client: &SafeHttpClient,
    endpoints: &ArxivEndpoints,
    id: &ArxivId,
    allow_pdf: bool,
) -> Result<(PaperMeta, FetchedPaper), NetError> {
    std::thread::scope(|scope| {
        let meta_handle = scope.spawn(|| fetch_metadata(client, endpoints, id));
        let full_handle = scope.spawn(|| fetch_fulltext(client, endpoints, id, allow_pdf));

        let meta_res = meta_handle
            .join()
            .map_err(|_| NetError::Http("metadata worker panicked".to_owned()))?;
        let full_res = full_handle
            .join()
            .map_err(|_| NetError::Http("fulltext worker panicked".to_owned()))?;

        Ok((meta_res?, full_res?))
    })
}

/// Downloads the original PDF fallback for `id` (used when HTML conversion fails and `--no-pdf` is unset).
pub fn fetch_pdf(client: &SafeHttpClient, id: &ArxivId) -> Result<Vec<u8>, NetError> {
    fetch_pdf_with_endpoints(client, &ArxivEndpoints::default(), id)
}

pub fn fetch_metadata(
    client: &SafeHttpClient,
    endpoints: &ArxivEndpoints,
    id: &ArxivId,
) -> Result<PaperMeta, NetError> {
    let raw_url = format!(
        "{}?id_list={}&max_results=1",
        endpoints.api_query_base,
        id.as_str()
    );
    let url = client.parse_url(&raw_url)?;
    let resp = client.get_bounded(&url, &[], 2 * 1024 * 1024)?;
    if resp.status != 200 {
        return Err(NetError::HttpStatus {
            status: resp.status,
            url: resp.final_url,
        });
    }
    let xml = String::from_utf8_lossy(&resp.body);
    parse_atom_metadata(&xml, id)
}

/// Parses an arXiv Atom API response using XXE-proof `roxmltree`.
pub fn parse_atom_metadata(xml: &str, id: &ArxivId) -> Result<PaperMeta, NetError> {
    let doc =
        roxmltree::Document::parse(xml).map_err(|e| NetError::Parse(format!("Atom XML: {e}")))?;

    let entry = doc
        .descendants()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "entry"
                && n.tag_name().namespace() == Some(ATOM_NS)
        })
        .ok_or_else(|| NetError::NotFound(format!("arXiv has no paper with ID {id}")))?;

    let raw_title = child_text(entry, ATOM_NS, "title")
        .ok_or_else(|| NetError::NotFound(format!("arXiv entry missing title for {id}")))?;
    let title = collapse_ws(&raw_title);
    if title.eq_ignore_ascii_case("error") {
        let summary = child_text(entry, ATOM_NS, "summary")
            .map(|s| collapse_ws(&s))
            .unwrap_or_default();
        return Err(NetError::NotFound(format!(
            "arXiv API error for {id}: {summary}"
        )));
    }

    let authors: Vec<String> = entry
        .children()
        .filter(|n| {
            n.is_element()
                && n.tag_name().name() == "author"
                && n.tag_name().namespace() == Some(ATOM_NS)
        })
        .filter_map(|a| child_text(a, ATOM_NS, "name"))
        .map(|s| collapse_ws(&s))
        .filter(|s| !s.is_empty())
        .collect();

    let abstract_text = child_text(entry, ATOM_NS, "summary")
        .map(|s| collapse_ws(&s))
        .unwrap_or_default();

    let published = child_text(entry, ATOM_NS, "published")
        .map(|s| s.trim().chars().take(10).collect::<String>())
        .filter(|s| s.len() == 10);

    let primary_category = entry
        .children()
        .find(|n| {
            n.is_element()
                && n.tag_name().name() == "primary_category"
                && n.tag_name().namespace() == Some(ARXIV_NS)
        })
        .and_then(|n| n.attribute("term"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(PaperMeta {
        arxiv_id: id.clone(),
        title,
        authors,
        abstract_text,
        published,
        primary_category,
    })
}

fn fetch_fulltext(
    client: &SafeHttpClient,
    endpoints: &ArxivEndpoints,
    id: &ArxivId,
    allow_pdf: bool,
) -> Result<FetchedPaper, NetError> {
    // 1. Try native arXiv HTML (keeps version if requested).
    let arxiv_html_url = format!("{}/{}", endpoints.arxiv_html_base, id.as_str());
    if let Some(paper) = try_fetch_html(client, &arxiv_html_url, HtmlSource::ArxivHtml) {
        return Ok(paper);
    }

    // 2. Try ar5iv (MUST strip version suffix `vN` — ar5iv only serves unversioned IDs).
    let ar5iv_url = format!("{}/{}", endpoints.ar5iv_html_base, id.base());
    if let Some(paper) = try_fetch_html(client, &ar5iv_url, HtmlSource::Ar5iv) {
        return Ok(paper);
    }

    if !allow_pdf {
        return Err(NetError::NotFound(format!(
            "no HTML version found for {id}"
        )));
    }

    let pdf_bytes = fetch_pdf_with_endpoints(client, endpoints, id)?;
    Ok(FetchedPaper::Pdf { bytes: pdf_bytes })
}

fn try_fetch_html(
    client: &SafeHttpClient,
    raw_url: &str,
    source: HtmlSource,
) -> Option<FetchedPaper> {
    let url = client.parse_url(raw_url).ok()?;
    let resp = match client.get_bounded(&url, &[], Limits::MAX_HTML_BYTES) {
        Ok(r) => r,
        Err(e) => {
            debug!(url = raw_url, err = %e, "HTML candidate fetch failed");
            return None;
        }
    };
    if resp.status == 200
        && resp.content_type.to_ascii_lowercase().contains("html")
        && bytes_contains(&resp.body, b"ltx_document")
        && !bytes_contains(&resp.body, b"Conversion to HTML had a Fatal error")
    {
        return Some(FetchedPaper::Html {
            source,
            final_url: resp.final_url,
            bytes: resp.body,
        });
    }
    None
}

fn fetch_pdf_with_endpoints(
    client: &SafeHttpClient,
    endpoints: &ArxivEndpoints,
    id: &ArxivId,
) -> Result<Vec<u8>, NetError> {
    let raw_url = format!("{}/{}", endpoints.arxiv_pdf_base, id.as_str());
    let url = client.parse_url(&raw_url)?;
    let resp = client.get_bounded(&url, &[], Limits::MAX_PDF_BYTES)?;
    if resp.status != 200 || !resp.body.starts_with(b"%PDF") {
        return Err(NetError::NotFound(format!(
            "could not download PDF for {id} (HTTP {})",
            resp.status
        )));
    }
    Ok(resp.body)
}

/// 4-thread concurrent figure downloader feeding a bounded depth-2 channel so `arxiv2pb-core`
/// decodes, encodes, and writes figures 1-at-a-time without spiking RSS.
pub struct HttpFigureFetcher<'a> {
    client: &'a SafeHttpClient,
}

impl<'a> HttpFigureFetcher<'a> {
    #[must_use]
    pub const fn new(client: &'a SafeHttpClient) -> Self {
        Self { client }
    }
}

impl FigureFetcher for HttpFigureFetcher<'_> {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        if urls.is_empty() {
            return;
        }
        let workers = urls.len().min(4);
        let next_idx = AtomicUsize::new(0);
        let (tx, rx) = mpsc::sync_channel::<(usize, Result<Vec<u8>, FigureFetchError>)>(2);

        std::thread::scope(|scope| {
            for _ in 0..workers {
                let tx_worker = tx.clone();
                let next_ref = &next_idx;
                let client = self.client;
                scope.spawn(move || {
                    loop {
                        let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                        if idx >= urls.len() {
                            break;
                        }
                        let raw_url = &urls[idx];
                        let res = fetch_one_figure(client, raw_url);
                        if tx_worker.send((idx, res)).is_err() {
                            break;
                        }
                    }
                });
            }
            drop(tx);

            for (idx, res) in rx {
                on_item(idx, res);
            }
        });
    }
}

fn fetch_one_figure(client: &SafeHttpClient, raw_url: &str) -> Result<Vec<u8>, FigureFetchError> {
    let url = match client.parse_url(raw_url) {
        Ok(u) => u,
        Err(e) => {
            warn!(url = raw_url, err = %e, "blocked external figure URL");
            return Err(FigureFetchError::BlockedHost(raw_url.to_owned()));
        }
    };
    match client.get_bounded(&url, &[], Limits::MAX_FIGURE_BYTES) {
        Ok(resp) if resp.status == 200 => Ok(resp.body),
        Ok(resp) => Err(FigureFetchError::Failed(format!(
            "HTTP {} for {raw_url}",
            resp.status
        ))),
        Err(NetError::Policy(_)) => Err(FigureFetchError::BlockedHost(raw_url.to_owned())),
        Err(e) => Err(FigureFetchError::Failed(e.to_string())),
    }
}

fn child_text(parent: roxmltree::Node<'_, '_>, ns: &str, name: &str) -> Option<String> {
    parent
        .children()
        .find(|n| {
            n.is_element() && n.tag_name().name() == name && n.tag_name().namespace() == Some(ns)
        })
        .and_then(|n| n.text())
        .map(str::to_owned)
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
