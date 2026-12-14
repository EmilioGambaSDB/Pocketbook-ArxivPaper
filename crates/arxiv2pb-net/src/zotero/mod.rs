//! Zotero Web API v3 inbox client with `SecretString` credentials, percent-encoded path segments,
//! paginated listing, and iterative HTTP 412 conflict retries capped at `Limits::ZOTERO_412_RETRIES`.

mod types;

use arxiv2pb_core::Limits;
use secrecy::ExposeSecret;
use serde_json::Value;
use tracing::debug;

use crate::policy::{NetError, SafeHttpClient};

pub use self::types::{InboxItem, LibraryType, ZoteroConfig, ZoteroTag};
use self::types::{
    PatchTagsBody, RawZoteroItem, encode_query, encode_seg, extract_arxiv_id_from_zotero_data,
    extract_tags,
};

const MAX_ZOTERO_JSON_BYTES: usize = 8 * 1024 * 1024;

/// Zotero API v3 inbox client.
pub struct ZoteroInbox<'a> {
    client: &'a SafeHttpClient,
    cfg: ZoteroConfig,
}

impl<'a> ZoteroInbox<'a> {
    #[must_use]
    pub const fn new(client: &'a SafeHttpClient, cfg: ZoteroConfig) -> Self {
        Self { client, cfg }
    }

    fn library_base(&self) -> String {
        let base = self.cfg.api_base.trim_end_matches('/');
        format!(
            "{base}/{}/{}",
            self.cfg.library_type.as_segment(),
            encode_seg(&self.cfg.library_id)
        )
    }

    fn active_collection(&self) -> Option<&str> {
        self.cfg
            .collection
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty())
    }

    fn items_top_url(&self, query: &str) -> String {
        let path = match self.active_collection() {
            Some(coll) => format!(
                "{}/collections/{}/items/top",
                self.library_base(),
                encode_seg(coll)
            ),
            None => format!("{}/items/top", self.library_base()),
        };
        if self.active_collection().is_some() {
            format!("{path}?{query}")
        } else {
            format!("{path}?{query}&tag={}", encode_query(&self.cfg.inbox_tag))
        }
    }

    fn auth_headers(&self) -> [(&'static str, &str); 2] {
        [
            ("Zotero-API-Key", self.cfg.api_key.expose_secret()),
            ("Zotero-API-Version", "3"),
        ]
    }

    /// Lightweight `limit=1&format=keys` check returning the `Total-Results` header count.
    pub fn pending_count(&self) -> Result<usize, NetError> {
        let url = self
            .client
            .parse_url(&self.items_top_url("format=keys&limit=1"))?;
        let resp = self
            .client
            .get_bounded(&url, &self.auth_headers(), 64 * 1024)?;
        if resp.status != 200 {
            return Err(NetError::HttpStatus {
                status: resp.status,
                url: resp.final_url,
            });
        }
        Ok(resp
            .header("total-results")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0))
    }

    /// Lists all pending inbox items across paginated Zotero responses, skipping items already
    /// carrying `done_tag` or `failed_tag`.
    pub fn pending(&self) -> Result<Vec<InboxItem>, NetError> {
        let mut items = Vec::new();
        let mut start = 0usize;
        loop {
            let url = self
                .client
                .parse_url(&self.items_top_url(&format!("format=json&limit=100&start={start}")))?;
            let resp =
                self.client
                    .get_bounded(&url, &self.auth_headers(), MAX_ZOTERO_JSON_BYTES)?;
            if resp.status != 200 {
                return Err(NetError::HttpStatus {
                    status: resp.status,
                    url: resp.final_url,
                });
            }
            let batch: Vec<RawZoteroItem> = serde_json::from_slice(&resp.body)
                .map_err(|e| NetError::Parse(format!("Zotero JSON: {e}")))?;
            let batch_len = batch.len();
            let total = resp
                .header("total-results")
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(batch_len);
            self.collect_pending_batch(batch, &mut items);
            start += batch_len;
            if batch_len == 0 || start >= total {
                return Ok(items);
            }
        }
    }

    fn collect_pending_batch(&self, batch: Vec<RawZoteroItem>, out: &mut Vec<InboxItem>) {
        for raw in batch {
            let tags = extract_tags(&raw.data);
            if tags
                .iter()
                .any(|t| t.tag == self.cfg.done_tag || t.tag == self.cfg.failed_tag)
            {
                continue;
            }
            let title = raw
                .data
                .get("title")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            out.push(InboxItem {
                key: raw.key,
                version: raw.version,
                title,
                arxiv_id: extract_arxiv_id_from_zotero_data(&raw.data),
                tags,
            });
        }
    }

    /// Replaces `inbox_tag` with `done_tag` (when `ok`) or `failed_tag` (when `!ok`).
    /// Handles HTTP `412 Precondition Failed` conflicts iteratively (max `Limits::ZOTERO_412_RETRIES`).
    pub fn mark(&self, item: &mut InboxItem, ok: bool) -> Result<(), NetError> {
        let target_tag = if ok {
            &self.cfg.done_tag
        } else {
            &self.cfg.failed_tag
        };
        let item_url = self.client.parse_url(&format!(
            "{}/items/{}",
            self.library_base(),
            encode_seg(&item.key)
        ))?;

        for attempt in 0..=Limits::ZOTERO_412_RETRIES {
            let next_tags = self.build_next_tags(&item.tags, target_tag);
            let payload = serde_json::to_vec(&PatchTagsBody { tags: &next_tags })
                .map_err(|e| NetError::Parse(e.to_string()))?;
            let ver_str = item.version.to_string();
            let headers = [
                ("Zotero-API-Key", self.cfg.api_key.expose_secret()),
                ("Zotero-API-Version", "3"),
                ("If-Unmodified-Since-Version", ver_str.as_str()),
            ];
            let resp = self
                .client
                .patch_json_bounded(&item_url, &headers, &payload, 256 * 1024)?;

            if matches!(resp.status, 200 | 204) {
                item.tags = next_tags;
                return Ok(());
            }
            if resp.status == 412 {
                if attempt == Limits::ZOTERO_412_RETRIES {
                    return Err(NetError::ConflictRetriesExceeded {
                        item_key: item.key.clone(),
                    });
                }
                debug!(item_key = %item.key, attempt, "Zotero 412 conflict; refetching version");
                self.refresh_item(&item_url, item)?;
                continue;
            }
            return Err(NetError::HttpStatus {
                status: resp.status,
                url: resp.final_url,
            });
        }
        Err(NetError::ConflictRetriesExceeded {
            item_key: item.key.clone(),
        })
    }

    fn build_next_tags(&self, current: &[ZoteroTag], target_tag: &str) -> Vec<ZoteroTag> {
        let mut next: Vec<ZoteroTag> = current
            .iter()
            .filter(|t| t.tag != self.cfg.inbox_tag)
            .cloned()
            .collect();
        if !next.iter().any(|t| t.tag == target_tag) {
            next.push(ZoteroTag {
                tag: target_tag.to_owned(),
                tag_type: None,
            });
        }
        next
    }

    fn refresh_item(
        &self,
        item_url: &crate::policy::AllowlistedUrl,
        item: &mut InboxItem,
    ) -> Result<(), NetError> {
        let resp = self
            .client
            .get_bounded(item_url, &self.auth_headers(), 1024 * 1024)?;
        if resp.status != 200 {
            return Err(NetError::HttpStatus {
                status: resp.status,
                url: resp.final_url,
            });
        }
        let fresh: RawZoteroItem = serde_json::from_slice(&resp.body)
            .map_err(|e| NetError::Parse(format!("Zotero refresh JSON: {e}")))?;
        item.version = fresh.version;
        item.tags = extract_tags(&fresh.data);
        Ok(())
    }
}
