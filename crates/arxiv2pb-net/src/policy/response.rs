//! Bounded HTTP response reader, header helpers, and retry backoff timing.

use std::io::Read as _;
use std::sync::Arc;
use std::time::Duration;

use ureq::Agent;
use ureq::config::Config;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::transport::DefaultConnector;
use url::Url;

use super::url::{GlobalIpResolver, NetError, PolicyError, USER_AGENT};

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

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("zotero-api-key")
        || name.eq_ignore_ascii_case("if-unmodified-since-version")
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
    let mut reader = resp.into_body().into_reader();
    let mut body = Vec::new();
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| NetError::Http(e.to_string()))?;
        if n == 0 {
            break;
        }
        if body.len().saturating_add(n) > max_bytes {
            return Err(NetError::ResponseTooLarge { limit: max_bytes });
        }
        body.extend_from_slice(&buf[..n]);
    }
    Ok(HttpResponse {
        status,
        final_url: final_url.to_owned(),
        content_type,
        headers,
        body,
    })
}

fn map_ureq_err(err: ureq::Error) -> NetError {
    if let ureq::Error::Other(boxed) = err {
        return match boxed.downcast::<PolicyError>() {
            Ok(pe) => NetError::Policy(*pe),
            Err(other) => NetError::Http(other.to_string()),
        };
    }
    NetError::Http(err.to_string())
}

pub(super) fn send_single(
    agent: &Agent,
    method: &str,
    url: &Url,
    headers: &[(&str, &str)],
    include_sensitive: bool,
    json_body: Option<&[u8]>,
) -> Result<ureq::http::Response<ureq::Body>, NetError> {
    let filtered = headers
        .iter()
        .copied()
        .filter(|(k, _)| include_sensitive || !is_sensitive_header(k));
    let res = if method == "PATCH" {
        let mut req = agent
            .patch(url.as_str())
            .header("Content-Type", "application/json");
        for (k, v) in filtered {
            req = req.header(k, v);
        }
        req.send(json_body.unwrap_or(&[]))
    } else {
        let mut req = agent.get(url.as_str());
        for (k, v) in filtered {
            req = req.header(k, v);
        }
        req.call()
    };
    res.map_err(map_ureq_err)
}

pub(super) fn build_production_agent() -> Agent {
    // Single-TLS-provider policy uses audited `ring` (aws-lc-rs is banned in deny.toml).
    #[allow(deprecated)]
    let crypto = Arc::new(rustls::crypto::ring::default_provider());
    let tls = TlsConfig::builder()
        .provider(TlsProvider::Rustls)
        .root_certs(RootCerts::WebPki)
        .unversioned_rustls_crypto_provider(crypto)
        .build();
    let config = Config::builder()
        .https_only(true)
        .proxy(None)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(60)))
        .user_agent(USER_AGENT)
        .tls_config(tls)
        .build();
    Agent::with_parts(
        config,
        DefaultConnector::default(),
        GlobalIpResolver::default(),
    )
}
