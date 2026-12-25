//! Public HTTPS URL validator for unauthenticated article/image fetches (zero `ureq` imports).

use url::{Host, Url};

use super::url::{PolicyError, redact_url_userinfo};

/// Which URL validation policy applies to an outbound request and every redirect hop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum UrlPolicy {
    Allowlisted,
    PublicImage,
}

/// A validated public HTTPS URL (port 443, no userinfo, domain name only, excluding
/// `api.zotero.org`, `localhost`, `*.local`, and `*.internal`). DNS resolution still enforces
/// `is_global_ip` before TCP connect via `GlobalIpResolver`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicHttpsUrl(pub(super) Url);

impl PublicHttpsUrl {
    /// Parses and validates a public HTTPS image URL without consulting `ALLOWED_HOSTS`.
    pub fn parse(raw: &str) -> Result<Self, PolicyError> {
        let mut url = Url::parse(raw.trim()).map_err(|e| PolicyError::InvalidUrl {
            url: redact_url_userinfo(raw),
            reason: e.to_string(),
        })?;
        url.set_fragment(None);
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
                if is_blocked_public_host(&lower) {
                    Err(PolicyError::HostNotAllowed { host: lower })
                } else {
                    Ok(Self(url))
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

fn is_blocked_public_host(host: &str) -> bool {
    let normalized = host.trim_end_matches('.');
    normalized.is_empty()
        || is_same_or_subdomain(normalized, "api.zotero.org")
        || is_same_or_subdomain(normalized, "localhost")
        || is_same_or_subdomain(normalized, "local")
        || is_same_or_subdomain(normalized, "internal")
}

fn is_same_or_subdomain(host: &str, suffix: &str) -> bool {
    host == suffix
        || host
            .strip_suffix(suffix)
            .is_some_and(|prefix| prefix.ends_with('.'))
}
