//! Concurrent arXiv Atom metadata + HTML/ar5iv/PDF retrieval.

mod atom;
mod figures;

use arxiv2pb_core::{ArxivId, HtmlSource, Limits, PaperMeta};
use tracing::debug;

use crate::policy::{NetError, SafeHttpClient};

pub use self::atom::parse_atom_metadata;
pub use self::figures::HttpFigureFetcher;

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
        let meta = meta_handle
            .join()
            .map_err(|_| NetError::Http("metadata worker panicked".to_owned()))??;
        let full = full_handle
            .join()
            .map_err(|_| NetError::Http("fulltext worker panicked".to_owned()))??;
        Ok((meta, full))
    })
}

/// Downloads the original PDF fallback for `id`.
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
    parse_atom_metadata(&String::from_utf8_lossy(&resp.body), id)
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
    // 2. Try ar5iv (strip version suffix `vN` — ar5iv only serves unversioned IDs).
    let ar5iv_url = format!("{}/{}", endpoints.ar5iv_html_base, id.base());
    if let Some(paper) = try_fetch_html(client, &ar5iv_url, HtmlSource::Ar5iv) {
        return Ok(paper);
    }
    if !allow_pdf {
        return Err(NetError::NotFound(format!(
            "no HTML version found for {id}"
        )));
    }
    Ok(FetchedPaper::Pdf {
        bytes: fetch_pdf_with_endpoints(client, endpoints, id)?,
    })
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
    let url = client.parse_url(&format!("{}/{}", endpoints.arxiv_pdf_base, id.as_str()))?;
    let resp = client.get_bounded(&url, &[], Limits::MAX_PDF_BYTES)?;
    if resp.status != 200 || !resp.body.starts_with(b"%PDF") {
        return Err(NetError::NotFound(format!(
            "could not download PDF for {id} (HTTP {})",
            resp.status
        )));
    }
    Ok(resp.body)
}

fn bytes_contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}
