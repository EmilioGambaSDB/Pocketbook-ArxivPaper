//! 4-thread bounded-channel concurrent paper figure downloader (`FigureFetcher`).

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;

use arxiv2pb_core::{FigureFetchError, FigureFetcher, Limits};
use tracing::warn;

use crate::policy::{NetError, SafeHttpClient};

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
                let client = self.client;
                scope.spawn(move || {
                    loop {
                        let idx = next.fetch_add(1, Ordering::Relaxed);
                        if idx >= urls.len()
                            || tx_w
                                .send((idx, fetch_one_figure(client, &urls[idx])))
                                .is_err()
                        {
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
}

fn safe_log_url(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(200).collect()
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
    match client.get_bounded(&url, &[], Limits::MAX_FIGURE_BYTES) {
        Ok(resp) if resp.status == 200 => Ok(resp.body),
        Ok(resp) => Err(FigureFetchError::Failed(format!(
            "HTTP {} for {display_url}",
            resp.status
        ))),
        Err(NetError::Policy(_)) => Err(FigureFetchError::BlockedHost(display_url)),
        Err(e) => Err(FigureFetchError::Failed(e.to_string())),
    }
}
