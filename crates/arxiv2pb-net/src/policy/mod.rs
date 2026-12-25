//! SSRF-proof HTTP trust boundary: strict HTTPS allowlist, global-IP custom resolver,
//! manual hop-by-hop redirect validation, bounded streaming reads, and polite retries.

#[cfg(feature = "test-loopback")]
mod loopback;
mod public_url;
mod response;
mod url;

use ::url::Url;
use arxiv2pb_core::Limits;
use tracing::debug;
use ureq::Agent;

pub use self::public_url::PublicHttpsUrl;
use self::public_url::UrlPolicy;
pub use self::response::HttpResponse;
use self::response::{
    backoff_delay, build_production_agent, read_bounded_response, retry_delay, send_single,
};
pub use self::url::{
    ALLOWED_HOSTS, AllowlistedUrl, NetError, PolicyError, USER_AGENT, is_global_ip,
};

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
        Self {
            agent: build_production_agent(),
            mode: Mode::Production,
        }
    }

    #[cfg(feature = "test-loopback")]
    #[must_use]
    pub fn new_loopback_for_test(allowed_port: u16) -> Self {
        Self {
            agent: loopback::build_loopback_agent(allowed_port),
            mode: Mode::Loopback { port: allowed_port },
        }
    }

    /// Validates `raw` against this client's strict allowlist URL policy.
    pub fn parse_url(&self, raw: &str) -> Result<AllowlistedUrl, PolicyError> {
        match self.mode {
            Mode::Production => AllowlistedUrl::parse(raw),
            #[cfg(feature = "test-loopback")]
            Mode::Loopback { port } => loopback::parse_loopback_url(raw, port),
        }
    }

    /// Validates `raw` against this client's public-image URL policy (HTTPS, domain-only,
    /// excluding `api.zotero.org`, `localhost`, `*.local`, `*.internal`).
    pub fn parse_public_image_url(&self, raw: &str) -> Result<PublicHttpsUrl, PolicyError> {
        match self.mode {
            Mode::Production => PublicHttpsUrl::parse(raw),
            #[cfg(feature = "test-loopback")]
            Mode::Loopback { port } => {
                loopback::parse_loopback_url(raw, port).map(|u| PublicHttpsUrl(u.0))
            }
        }
    }

    fn parse_url_with_policy(&self, raw: &str, policy: UrlPolicy) -> Result<Url, PolicyError> {
        match policy {
            UrlPolicy::Allowlisted => self.parse_url(raw).map(|u| u.0),
            UrlPolicy::PublicImage => self.parse_public_image_url(raw).map(|u| u.0),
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
        self.execute_with_retry(
            "GET",
            url.url(),
            UrlPolicy::Allowlisted,
            headers,
            None,
            max_bytes,
        )
    }

    /// Executes an unauthenticated HTTP GET for a public image URL, re-validating every
    /// redirect hop against [`PublicHttpsUrl`] policy with strict streaming body cap.
    pub fn get_public_image_bounded(
        &self,
        url: &PublicHttpsUrl,
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        self.execute_with_retry(
            "GET",
            url.url(),
            UrlPolicy::PublicImage,
            &[],
            None,
            max_bytes,
        )
    }

    /// Executes an HTTP PATCH with JSON payload, retry only on `429`, and bounded response.
    pub fn patch_json_bounded(
        &self,
        url: &AllowlistedUrl,
        headers: &[(&str, &str)],
        json_body: &[u8],
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        self.execute_with_retry(
            "PATCH",
            url.url(),
            UrlPolicy::Allowlisted,
            headers,
            Some(json_body),
            max_bytes,
        )
    }

    fn execute_with_retry(
        &self,
        method: &str,
        initial_url: &Url,
        policy: UrlPolicy,
        headers: &[(&str, &str)],
        json_body: Option<&[u8]>,
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        let is_idempotent = method == "GET";
        for attempt in 0..3u32 {
            match self.follow_redirects(method, initial_url, policy, headers, json_body, max_bytes)
            {
                Ok(resp)
                    if attempt < 2
                        && (resp.status == 429
                            || (is_idempotent && matches!(resp.status, 502..=504))) =>
                {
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
                Err(e) if is_idempotent && attempt < 2 => {
                    let wait = backoff_delay(attempt, self.is_loopback());
                    debug!(attempt, ?wait, err = %e, "retrying transient transport error");
                    std::thread::sleep(wait);
                }
                Err(e) => return Err(e),
            }
        }
        Err(NetError::Http("request retries exhausted".to_owned()))
    }

    fn follow_redirects(
        &self,
        method: &str,
        initial_url: &Url,
        policy: UrlPolicy,
        headers: &[(&str, &str)],
        json_body: Option<&[u8]>,
        max_bytes: usize,
    ) -> Result<HttpResponse, NetError> {
        let mut current = initial_url.clone();
        let initial_origin = initial_url.origin();
        let mut include_sensitive = true;
        let mut cur_method = method;
        let mut cur_body = json_body;

        for hop in 0..=Limits::MAX_REDIRECTS {
            let resp = send_single(
                &self.agent,
                cur_method,
                &current,
                headers,
                include_sensitive,
                cur_body,
            )?;
            let status = resp.status().as_u16();
            if !matches!(status, 301 | 302 | 303 | 307 | 308) {
                return read_bounded_response(resp, current.as_str(), max_bytes);
            }
            if hop >= Limits::MAX_REDIRECTS {
                return Err(NetError::TooManyRedirects);
            }
            let Some(loc) = resp.headers().get("location").and_then(|v| v.to_str().ok()) else {
                return read_bounded_response(resp, current.as_str(), max_bytes);
            };
            let joined = self::url::join_redirect(&current, loc)?;
            let next = self.parse_url_with_policy(&joined, policy)?;
            let same_origin = next.origin() == initial_origin;
            if cur_method != "GET" && !same_origin {
                return Err(NetError::Policy(PolicyError::HostNotAllowed {
                    host: next.host_str().unwrap_or("").to_owned(),
                }));
            }
            // Monotonic latch prevents A -> B -> A redirects from re-attaching credentials.
            include_sensitive &= same_origin;
            if cur_method != "GET" && matches!(status, 301..=303) {
                cur_method = "GET";
                cur_body = None;
                include_sensitive = false;
            }
            current = next;
        }
        Err(NetError::TooManyRedirects)
    }

    const fn is_loopback(&self) -> bool {
        match self.mode {
            Mode::Production => false,
            #[cfg(feature = "test-loopback")]
            Mode::Loopback { .. } => true,
        }
    }
}
