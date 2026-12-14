//! Outbound URL allowlist, global-IP validation, and DNS-rebinding-proof `ureq` resolver.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use arxiv2pb_core::Limits;
use thiserror::Error;
use tracing::warn;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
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
pub struct AllowlistedUrl(pub(super) Url);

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
    let is_private = a == 10 || (a == 172 && b >= 16 && b <= 31) || (a == 192 && b == 168);
    let is_cgnat = a == 100 && b >= 64 && b <= 127;
    let is_doc = (a == 192 && b == 0 && c == 2)
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113);
    let is_special = a == 0
        || a == 127
        || (a == 169 && b == 254)
        || (a == 192 && b == 0 && c == 0)
        || (a == 198 && (b == 18 || b == 19))
        || a >= 224;
    !(is_private || is_cgnat || is_doc || is_special)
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

/// Custom `ureq` DNS resolver rejecting any non-global IP BEFORE TCP connect.
#[derive(Debug, Default)]
pub(super) struct GlobalIpResolver {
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
