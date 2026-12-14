//! Bounded HTTP response reader, header helpers, and retry backoff timing.

use std::io::Read as _;
use std::time::Duration;

use super::url::NetError;

/// Bounded HTTP response returned by [`super::SafeHttpClient`].
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub final_url: String,
    pub content_type: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl HttpResponse {
    #[must_use]
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

pub(super) fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("zotero-api-key")
}

pub(super) fn backoff_delay(attempt: u32, is_loopback: bool) -> Duration {
    if is_loopback {
        Duration::from_millis(25)
    } else {
        Duration::from_secs(u64::from(attempt + 1) * 2)
    }
}

pub(super) fn retry_delay(resp: &HttpResponse, attempt: u32, is_loopback: bool) -> Duration {
    resp.header("retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map_or_else(
            || backoff_delay(attempt, is_loopback),
            |secs| Duration::from_secs(secs.min(30)),
        )
}

pub(super) fn read_bounded_response(
    resp: ureq::http::Response<ureq::Body>,
    final_url: &str,
    max_bytes: usize,
) -> Result<HttpResponse, NetError> {
    let status = resp.status().as_u16();
    let content_type = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_owned();
    if let Some(cl) = resp
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<usize>().ok())
        && cl > max_bytes
    {
        return Err(NetError::ResponseTooLarge { limit: max_bytes });
    }
    let headers = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();
    let mut body = Vec::new();
    resp.into_body()
        .into_reader()
        .take((max_bytes as u64).saturating_add(1))
        .read_to_end(&mut body)
        .map_err(|e| NetError::Http(e.to_string()))?;
    if body.len() > max_bytes {
        return Err(NetError::ResponseTooLarge { limit: max_bytes });
    }
    Ok(HttpResponse {
        status,
        final_url: final_url.to_owned(),
        content_type,
        headers,
        body,
    })
}
