//! Image URL resolution and SVG-extension detection for remote and local HTML conversions.

use url::Url;

use crate::model::LOCAL_BASE_SENTINEL;
use crate::passes::allowlist::extract_uri_scheme;

/// Resolves an `<img src>` attribute relative to `effective_base`.
///
/// When `effective_base == LOCAL_BASE_SENTINEL`, absolute `http(s)` URLs and protocol-relative
/// `//host/path` references are normalized to `http(s)` URLs, non-http(s) schemes and leading-`/`
/// paths are rejected, and safe relative paths are passed through verbatim for a confined local
/// [`crate::FigureFetcher`] to resolve.
pub(super) fn resolve_figure_url(
    raw_src: &str,
    effective_base: &str,
    base: Option<&Url>,
) -> Option<String> {
    let trimmed = raw_src.trim();
    if trimmed.is_empty() {
        return None;
    }
    if effective_base == LOCAL_BASE_SENTINEL {
        return resolve_local_figure_ref(trimmed);
    }
    let parsed = Url::parse(trimmed)
        .ok()
        .or_else(|| base?.join(trimmed).ok())?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.into())
}

fn resolve_local_figure_ref(trimmed: &str) -> Option<String> {
    if trimmed.starts_with("//") {
        let joined = Url::parse(&format!("https:{trimmed}")).ok()?;
        return (joined.scheme() == "https" && joined.host_str().is_some()).then(|| joined.into());
    }
    if let Some(scheme) = extract_uri_scheme(trimmed) {
        if !matches!(scheme.as_str(), "http" | "https") {
            return None;
        }
        let parsed = Url::parse(trimmed).ok()?;
        return matches!(parsed.scheme(), "http" | "https").then(|| parsed.into());
    }
    if trimmed.starts_with('/') {
        return None;
    }
    Some(trimmed.to_owned())
}

/// Returns `true` when the URL or relative path ends with `.svg` after stripping query/fragment.
pub(super) fn is_svg_ref(url_or_path: &str) -> bool {
    if let Ok(u) = Url::parse(url_or_path) {
        return u.path().to_ascii_lowercase().ends_with(".svg");
    }
    let path = url_or_path.split(['?', '#']).next().unwrap_or(url_or_path);
    path.to_ascii_lowercase().ends_with(".svg")
}
