//! Loopback-pinned HTTP test transport strictly gated behind the `test-loopback` feature.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use ureq::Agent;
use ureq::config::Config;
use ureq::http::Uri;
use ureq::unversioned::resolver::{ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::{Host, Url};

use super::url::{AllowlistedUrl, PolicyError, USER_AGENT};

pub(super) fn parse_loopback_url(
    raw: &str,
    allowed_port: u16,
) -> Result<AllowlistedUrl, PolicyError> {
    let mut url = Url::parse(raw.trim()).map_err(|e| PolicyError::InvalidUrl {
        url: super::url::redact_url_userinfo(raw),
        reason: e.to_string(),
    })?;
    url.set_fragment(None);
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
    Ok(AllowlistedUrl(url))
}

#[derive(Debug)]
struct LoopbackOnlyResolver {
    allowed_port: u16,
}

impl Resolver for LoopbackOnlyResolver {
    fn resolve(
        &self,
        uri: &Uri,
        _config: &Config,
        _timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        if uri.host() != Some("127.0.0.1") || uri.port_u16().unwrap_or(80) != self.allowed_port {
            let err = PolicyError::HostNotAllowed {
                host: uri.host().unwrap_or("").to_owned(),
            };
            return Err(ureq::Error::Other(Box::new(err)));
        }
        let mut out = self.empty();
        out.push(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            self.allowed_port,
        ));
        Ok(out)
    }
}

pub(super) fn build_loopback_agent(allowed_port: u16) -> Agent {
    let config = Config::builder()
        .https_only(false)
        .proxy(None)
        .http_status_as_error(false)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(15)))
        .user_agent(USER_AGENT)
        .build();
    Agent::with_parts(
        config,
        DefaultConnector::default(),
        LoopbackOnlyResolver { allowed_port },
    )
}
