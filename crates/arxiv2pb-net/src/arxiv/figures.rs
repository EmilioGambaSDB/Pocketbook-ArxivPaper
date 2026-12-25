//! 4-thread bounded-channel concurrent paper figure downloader (`FigureFetcher`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use arxiv2pb_core::{FigureFetchError, FigureFetcher, Limits};
use tracing::warn;

use crate::policy::{HttpResponse, NetError, SafeHttpClient};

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
        fetch_streaming_with(urls, |raw| fetch_one_figure(self.client, raw), on_item);
    }
}

/// 4-thread concurrent public-image downloader for non-allowlisted HTTPS image hosts
/// (excluding `api.zotero.org`, `localhost`, `*.local`, `*.internal`, and raw IP literals).
pub struct PublicImageFetcher<'a> {
    client: &'a SafeHttpClient,
}

impl<'a> PublicImageFetcher<'a> {
    #[must_use]
    pub const fn new(client: &'a SafeHttpClient) -> Self {
        Self { client }
    }
}

impl FigureFetcher for PublicImageFetcher<'_> {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        fetch_streaming_with(
            urls,
            |raw| fetch_one_public_image(self.client, raw),
            on_item,
        );
    }
}

fn fetch_streaming_with<F>(
    urls: &[String],
    fetch_one: F,
    on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
) where
    F: Fn(&str) -> Result<Vec<u8>, FigureFetchError> + Sync,
{
    if urls.is_empty() {
        return;
    }
    let workers = urls.len().min(4);
    let next_idx = AtomicUsize::new(0);
    let (tx, rx) = mpsc::sync_channel::<(usize, Result<Vec<u8>, FigureFetchError>)>(2);

    std::thread::scope(|scope| {
        for _ in 0..workers {
            let tx_w = tx.clone();
            let next = &next_idx;
            let fetch = &fetch_one;
            scope.spawn(move || {
                loop {
                    let idx = next.fetch_add(1, Ordering::Relaxed);
                    if idx >= urls.len() || tx_w.send((idx, fetch(&urls[idx]))).is_err() {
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

fn safe_log_url(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(200).collect()
}

fn is_non_image_content_type(content_type: &str) -> bool {
    let media_type = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    matches!(
        media_type.as_str(),
        "text/html" | "application/json" | "application/xhtml+xml"
    )
}

fn map_figure_result(
    result: Result<HttpResponse, NetError>,
    display_url: String,
    reject_non_image: bool,
) -> Result<Vec<u8>, FigureFetchError> {
    match result {
        Ok(resp) if resp.status == 200 => {
            if reject_non_image && is_non_image_content_type(&resp.content_type) {
                return Err(FigureFetchError::Failed(format!(
                    "unexpected content-type {} for {display_url}",
                    safe_log_url(&resp.content_type)
                )));
            }
            Ok(resp.body)
        }
        Ok(resp) => Err(FigureFetchError::Failed(format!(
            "HTTP {} for {display_url}",
            resp.status
        ))),
        Err(NetError::Policy(_)) => Err(FigureFetchError::BlockedHost(display_url)),
        Err(e) => Err(FigureFetchError::Failed(e.to_string())),
    }
}

fn fetch_one_figure(client: &SafeHttpClient, raw_url: &str) -> Result<Vec<u8>, FigureFetchError> {
    let display_url = safe_log_url(raw_url);
    let url = match client.parse_url(raw_url) {
        Ok(u) if u.url().host_str() != Some("api.zotero.org") => u,
        Ok(_) => {
            warn!(url = %display_url, "blocked Zotero API host in figure fetch");
            return Err(FigureFetchError::BlockedHost(display_url));
        }
        Err(e) => {
            warn!(url = %display_url, err = %e, "blocked external figure URL");
            return Err(FigureFetchError::BlockedHost(display_url));
        }
    };
    map_figure_result(
        client.get_bounded(&url, &[], Limits::MAX_FIGURE_BYTES),
        display_url,
        false,
    )
}

fn fetch_one_public_image(
    client: &SafeHttpClient,
    raw_url: &str,
) -> Result<Vec<u8>, FigureFetchError> {
    let display_url = safe_log_url(raw_url);
    let url = client.parse_public_image_url(raw_url).map_err(|e| {
        warn!(url = %display_url, err = %e, "blocked external public image URL");
        FigureFetchError::BlockedHost(display_url.clone())
    })?;
    map_figure_result(
        client.get_public_image_bounded(&url, Limits::MAX_FIGURE_BYTES),
        display_url,
        true,
    )
}
