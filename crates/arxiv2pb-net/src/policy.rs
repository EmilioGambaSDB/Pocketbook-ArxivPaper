//! SSRF-proof HTTP trust boundary: strict HTTPS allowlist, global-IP custom resolver,
//! manual hop-by-hop redirect validation, bounded streaming reads, and polite retries.

use std::io::Read as _;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::Arc;
use std::time::Duration;

use arxiv2pb_core::Limits;
use thiserror::Error;
use tracing::{debug, warn};
use ureq::Agent;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::DefaultConnector;
use ureq::unversioned::transport::NextTimeout;
use url::{Host, Url};

pub const USER_AGENT: &str =
    "arxiv2pb/0.2.0 (+https://github.com/EmilioGambaSDB/Pocketbook-ArxivPaper)";

/// Exact domain allowlist for all production outbound HTTP requests.
pub const ALLOWED_HOSTS: &[&str] = &[
    "arxiv.org",
    "export.arxiv.org",
    "ar5iv.labs.arxiv.org",
    "ar5iv.org",
    "api.zotero.org",
];

#[derive(Debug, Clone, Error)]
pub enum PolicyError {
    #[error("invalid URL {url:?}: {reason}")]
    InvalidUrl { url: String, reason: String },
    #[error("forbidden URL scheme {scheme:?} (HTTPS required)")]
    ForbiddenScheme { scheme: String },
    #[error("URL must not contain userinfo credentials")]
    ForbiddenUserinfo,
    #[error("forbidden port {port} (default HTTPS 443 required)")]
    ForbiddenPort { port: u16 },
    #[error("host {host:?} is not in the outbound allowlist")]
    HostNotAllowed { host: String },
}

#[derive(Debug, Error)]
pub enum NetError {
    #[error("security policy rejected request: {0}")]
    Policy(#[from] PolicyError),
    #[error("too many HTTP redirects (limit: {})", Limits::MAX_REDIRECTS)]
    TooManyRedirects,
    #[error("HTTP response exceeded maximum size limit ({limit} bytes)")]
    ResponseTooLarge { limit: usize },
    #[error("HTTP request failed: {0}")]
    Http(String),
    #[error("unexpected HTTP status {status} for {url}")]
    HttpStatus { status: u16, url: String },
    #[error("invalid metadata or API payload: {0}")]
    Parse(String),
    #[error("paper not found or unavailable: {0}")]
    NotFound(String),
    #[error(
        "Zotero HTTP 412 conflict persisted after {} retries for item {item_key}",
        Limits::ZOTERO_412_RETRIES
    )]
    ConflictRetriesExceeded { item_key: String },
    #[error("invalid SMTP attachment {0}")]
    InvalidAttachment(String),
    #[error("attachment {name} is {actual} bytes, exceeding the {limit} byte limit")]
    AttachmentTooLarge {
        name: String,
        actual: u64,
        limit: usize,
    },
    #[error("SMTP delivery failed: {0}")]
    Mail(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

/// A validated URL guaranteed to match the outbound security policy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowlistedUrl(Url);

impl AllowlistedUrl {
    /// Parses and validates a URL against the strict production allowlist (HTTPS, port 443,
    /// no userinfo, exact domain match in [`ALLOWED_HOSTS`], no raw IP literals).
    pub fn parse(raw: &str) -> Result<Self, PolicyError> {
        let url = Url::parse(raw.trim()).map_err(|e| PolicyError::InvalidUrl {
            url: raw.to_owned(),
            reason: e.to_string(),
        })?;
        if url.scheme() != "https" {
            return Err(PolicyError::ForbiddenScheme {
                scheme: url.scheme().to_owned(),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(PolicyError::ForbiddenUserinfo);
        }
        if let Some(port) = url.port()
            && port != 443
        {
            return Err(PolicyError::ForbiddenPort { port });
        }
        match url.host() {
            Some(Host::Domain(domain)) => {
                let lower = domain.to_ascii_lowercase();
                if ALLOWED_HOSTS.contains(&lower.as_str()) {
                    Ok(Self(url))
                } else {
                    Err(PolicyError::HostNotAllowed { host: lower })
                }
            }
            Some(Host::Ipv4(ip)) => Err(PolicyError::HostNotAllowed {
                host: ip.to_string(),
            }),
            Some(Host::Ipv6(ip)) => Err(PolicyError::HostNotAllowed {
                host: ip.to_string(),
            }),
            None => Err(PolicyError::HostNotAllowed {
                host: String::new(),
            }),
        }
    }

    #[cfg(feature = "test-loopback")]
    pub(crate) fn parse_loopback(raw: &str, allowed_port: u16) -> Result<Self, PolicyError> {
        let url = Url::parse(raw.trim()).map_err(|e| PolicyError::InvalidUrl {
            url: raw.to_owned(),
            reason: e.to_string(),
        })?;
        if url.scheme() != "http" {
            return Err(PolicyError::ForbiddenScheme {
                scheme: url.scheme().to_owned(),
            });
        }
        if !url.username().is_empty() || url.password().is_some() {
            return Err(PolicyError::ForbiddenUserinfo);
        }
        if url.host() != Some(Host::Ipv4(Ipv4Addr::LOCALHOST)) {
            return Err(PolicyError::HostNotAllowed {
                host: url.host_str().unwrap_or("").to_owned(),
            });
        }
        let port = url.port().unwrap_or(80);
        if port != allowed_port {
            return Err(PolicyError::ForbiddenPort { port });
        }
        Ok(Self(url))
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        self.0.as_str()
    }

    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.0
    }
}

/// Returns true ONLY for globally routable unicast IP addresses.
/// Rejects loopback, RFC 1918 private, RFC 6598 CGNAT, link-local / cloud metadata (`169.254/16`),
/// IPv6 ULA (`fc00::/7`), link-local (`fe80::/10`), multicast, documentation, unspecified, and
/// IPv4-mapped IPv6 addresses pointing to non-global IPv4 ranges.
#[must_use]
pub fn is_global_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_global_v4(v4),
        IpAddr::V6(v6) => is_global_v6(v6),
    }
}

const fn is_global_v4(v4: Ipv4Addr) -> bool {
    let [a, b, c, _] = v4.octets();
    let is_unspecified = a == 0;
    let is_private = a == 10 || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168);
    let is_cgnat = a == 100 && b >= 64 && b <= 127;
    let is_loopback = a == 127;
    let is_link_local = a == 169 && b == 254;
    let is_ietf_protocol = a == 192 && b == 0 && c == 0;
    let is_doc = (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    let is_benchmark = a == 198 && (b == 18 || b == 19);
    let is_multicast_or_reserved = a >= 224;

    !(is_unspecified
        || is_private
        || is_cgnat
        || is_loopback
        || is_link_local
        || is_ietf_protocol
        || is_doc
        || is_benchmark
        || is_multicast_or_reserved)
}

fn is_global_v6(v6: Ipv6Addr) -> bool {
    if let Some(v4) = v6.to_ipv4_mapped() {
        return is_global_v4(v4);
    }
    if v6.is_unspecified() || v6.is_loopback() || v6.is_multicast() {
        return false;
    }
    let segs = v6.segments();
    let is_ula = (segs[0] & 0xfe00) == 0xfc00;
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80;
    let is_site_local = (segs[0] & 0xffc0) == 0xfec0;
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    !(is_ula || is_link_local || is_site_local || is_doc)
}

/// Custom `ureq` DNS resolver rejecting any non-global IP BEFORE TCP connect (eliminates DNS-rebinding TOCTOU).
#[derive(Debug, Default)]
struct GlobalIpResolver {
    inner: DefaultResolver,
}

impl Resolver for GlobalIpResolver {
    fn resolve(
        &self,
        uri: &Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        let resolved = self.inner.resolve(uri, config, timeout)?;
        let mut allowed = self.empty();
        for &addr in &resolved {
            if !is_global_ip(addr.ip()) {
                warn!(ip = %addr.ip(), host = ?uri.host(), "blocked non-global DNS resolution");
                return Err(ureq::Error::HostNotFound);
            }
            allowed.push(addr);
        }
        if allowed.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(allowed)
    }
}

#[cfg(feature = "test-loopback")]
#[derive(Debug)]
struct LoopbackOnlyResolver {
    allowed_port: u16,
}

#[cfg(feature = "test-loopback")]
impl Resolver for LoopbackOnlyResolver {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if uri.host() != Some("127.0.0.1") {
            return Err(ureq::Error::HostNotFound);
        }
        let port = uri.port_u16().unwrap_or(80);
        if port != self.allowed_port {
            return Err(ureq::Error::HostNotFound);
        }
        let mut out = self.empty();
        out.push(std::net::SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            port,
        ));
        Ok(out)
    }
}

/// Bounded HTTP response returned by [`SafeHttpClient`].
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

#[derive(Debug, Clone, Copy)]
enum Mode {
    Production,
    #[cfg(feature = "test-loopback")]
    Loopback {
        port: u16,
    },
}

/// Hardened synchronous HTTP client enforcing HTTPS allowlist, global-IP DNS validation,
/// manual hop-by-hop redirect validation, bounded response reads, and polite retries.
#[derive(Debug, Clone)]
pub struct SafeHttpClient {
    agent: Agent,
    mode: Mode,
}

impl Default for SafeHttpClient {
    fn default() -> Self {
        Self::new()
    }
}

impl SafeHttpClient {
    /// Creates a production client with `rustls` + `ring`, `webpki-roots`, HTTPS-only,
    /// global-IP custom DNS resolver, and disabled automatic redirects.
    #[must_use]
    pub fn new() -> Self {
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
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_global(Some(Duration::from_secs(60)))
            .user_agent(USER_AGENT)
            .tls_config(tls)
            .build();
        let agent = Agent::with_parts(
            config,
            DefaultConnector::default(),
            GlobalIpResolver::default(),
        );
        Self {
            agent,
            mode: Mode::Production,
        }
    }

    #[cfg(feature = "test-loopback")]
    #[must_use]
    pub fn new_loopback_for_test(allowed_port: u16) -> Self {
        let config = Config::builder()
            .https_only(false)
            .http_status_as_error(false)
            .max_redirects(0)
            .max_redirects_will_error(false)
            .timeout_connect(Some(Duration::from_secs(5)))
            .timeout_global(Some(Duration::from_secs(15)))
            .user_agent(USER_AGENT)
            .build();
        let agent = Agent::with_parts(
            config,
            DefaultConnector::default(),
            LoopbackOnlyResolver { allowed_port },
        );
        Self {
            agent,
            mode: Mode::Loopback { port: allowed_port },
        }
    }

    /// Validates `raw` against this client's URL policy (strict HTTPS allowlist in production;
    /// pinned `127.0.0.1:<port>` in `test-loopback` mode).
    pub fn parse_url(&self, raw: &str) -> Result<AllowlistedUrl, PolicyError> {
        match self.mode {
            Mode::Production => AllowlistedUrl::parse(raw),
            #[cfg(feature = "test-loopback")]
            Mode::Loopback { port } => AllowlistedUrl::parse_loopback(raw, port),
        }
    }

    /// Executes an HTTP GET with retry on `429/502/503/504`, manual hop-by-hop redirect validation
    /// (max 5 hops), and strict streaming body cap (`max_bytes`).
    pub fn get_bounded(
        &self,
        url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        self.execute_with_retry("GET", url, headers, None, max_bytes)
    }

    /// Executes an HTTP PATCH with JSON payload, retry on `429/502/503/504`, and bounded response.
    pub fn patch_json_bounded(
        &self,
        url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        json_body: &[u8],
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        self.execute_with_retry("PATCH", url, headers, Some(json_body), max_bytes)
    }

    fn execute_with_retry(
        &self,
        method: &str,
        initial_url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        json_body: Option<&[u8]>,
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        let mut last_err: Option<NetError> = None;
        for attempt in 0..3u32 {
            match self.execute_following_redirects(
                method,
                initial_url,
                headers,
                json_body,
                max_bytes,
            ) {
                Ok(resp) if matches!(resp.status, 429 | 502 | 503 | 504) && attempt < 2 => {
                    let wait = retry_delay(&resp, attempt, self.is_loopback());
                    debug!(status = resp.status, attempt, ?wait, url = %resp.final_url, "retrying transient HTTP status");
                    std::thread::sleep(wait);
                }
                Ok(resp) => return Ok(resp),
                Err(
                    e @ (NetError::Policy(_)
                    | NetError::TooManyRedirects
                    | NetError::ResponseTooLarge { .. }),
                ) => return Err(e),
                Err(e) if attempt < 2 => {
                    let wait = if self.is_loopback() {
                        Duration::from_millis(25)
                    } else {
                        Duration::from_secs(u64::from(attempt + 1) * 2)
                    };
                    debug!(attempt, ?wait, err = %e, "retrying transient transport error");
                    last_err = Some(e);
                    std::thread::sleep(wait);
                }
                Err(e) => return Err(e),
            }
        }
        Err(last_err.unwrap_or_else(|| NetError::Http("request retries exhausted".to_owned())))
    }

    fn execute_following_redirects(
        &self,
        method: &str,
        initial_url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        json_body: Option<&[u8]>,
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        let mut current = initial_url.clone();
        let initial_host = current.url().host_str().unwrap_or("").to_owned();

        for hop in 0..=Limits::MAX_REDIRECTS {
            let same_host = current.url().host_str().unwrap_or("") == initial_host;
            let resp = self.send_single(method, &current, headers, same_host, json_body)?;
            let status = resp.status().as_u16();

            if matches!(status, 301 | 302 | 303 | 307 | 308) {
                if hop >= Limits::MAX_REDIRECTS {
                    return Err(NetError::TooManyRedirects);
                }
                let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                    return read_bounded_response(resp, current.as_str(), max_bytes);
                };
                let joined =
                    current
                        .url()
                        .join(loc.trim())
                        .map_err(|e| PolicyError::InvalidUrl {
                            url: loc.to_owned(),
                            reason: e.to_string(),
                        })?;
                current = self.parse_url(joined.as_str())?;
                continue;
            }

            return read_bounded_response(resp, current.as_str(), max_bytes);
        }

        Err(NetError::TooManyRedirects)
    }

    fn send_single(
        &self,
        method: &str,
        url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        include_sensitive_headers: bool,
        json_body: Option<&[u8]>,
    ) -> Result<ureq::http::Response<ureq::Body>, NetError> {
        if method == "PATCH" {
            let mut req = self
                .agent
                .patch(url.as_str())
                .header("Content-Type", "application/json");
            for &(k, v) in headers {
                if include_sensitive_headers || !is_sensitive_header(k) {
                    req = req.header(k, v);
                }
            }
            req.send(json_body.unwrap_or(&[]))
                .map_err(|e| NetError::Http(e.to_string()))
        } else {
            let mut req = self.agent.get(url.as_str());
            for &(k, v) in headers {
                if include_sensitive_headers || !is_sensitive_header(k) {
                    req = req.header(k, v);
                }
            }
            req.call().map_err(|e| NetError::Http(e.to_string()))
        }
    }

    const fn is_loopback(&self) -> bool {
        match self.mode {
            Mode::Production => false,
            #[cfg(feature = "test-loopback")]
            Mode::Loopback { .. } => true,
        }
    }
}

fn is_sensitive_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization") || name.eq_ignore_ascii_case("zotero-api-key")
}

fn retry_delay(resp: &HttpResponse, attempt: u32, is_loopback: bool) -> Duration {
    if let Some(secs) = resp
        .header("retry-after")
        .and_then(|v| v.trim().parse::<u64>().ok())
    {
        return Duration::from_secs(secs.min(30));
    }
    if is_loopback {
        Duration::from_millis(25)
    } else {
        Duration::from_secs(u64::from(attempt + 1) * 2)
    }
}

fn read_bounded_response(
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

    let headers: Vec<(String, String)> = resp
        .headers()
        .iter()
        .filter_map(|(k, v)| Some((k.as_str().to_owned(), v.to_str().ok()?.to_owned())))
        .collect();

    let mut body = Vec::new();
    let cap = (max_bytes as u64).saturating_add(1);
    resp.into_body()
        .into_reader()
        .take(cap)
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
