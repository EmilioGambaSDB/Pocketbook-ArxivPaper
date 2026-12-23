//! Zotero Web API v3 inbox client with `SecretString` credentials, percent-encoded path segments,
//! paginated listing, and iterative HTTP 412 conflict retries capped at `Limits::ZOTERO_412_RETRIES`.

mod types;

use std::collections::HashSet;

use arxiv2pb_core::Limits;
use secrecy::ExposeSecret;
use serde_json::Value;
use tracing::debug;

use crate::policy::{NetError, SafeHttpClient};

pub use self::types::{InboxItem, LibraryType, ZoteroConfig, ZoteroTag};
use self::types::{
    PatchTagsBody, RawZoteroItem, build_next_tags, encode_seg, encode_tag_value,
    extract_arxiv_id_from_zotero_data, extract_tags, parse_total_results,
};

const MAX_ZOTERO_JSON_BYTES: usize = 8 * 1024 * 1024;
const MAX_ZOTERO_PAGES: usize = 20;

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

    fn items_top_url(&self, query: &str) -> String {
        let coll = self
            .cfg
            .collection
            .as_deref()
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let done_excl = encode_tag_value(&self.cfg.done_tag);
        let fail_excl = encode_tag_value(&self.cfg.failed_tag);
        let base_filter = "itemType=-attachment%20%7C%7C%20note";
        match coll {
            Some(c) => format!(
                "{}/collections/{}/items/top?{query}&{base_filter}&tag=-{done_excl}&tag=-{fail_excl}",
                self.library_base(),
                encode_seg(c)
            ),
            None => format!(
                "{}/items/top?{query}&{base_filter}&tag={}&tag=-{done_excl}&tag=-{fail_excl}",
                self.library_base(),
                encode_tag_value(&self.cfg.inbox_tag)
            ),
        }
    }

    fn auth_headers(&self) -> [(&'static str, &str); 2] {
        [
            ("Zotero-API-Key", self.cfg.api_key.expose_secret()),
            ("Zotero-API-Version", "3"),
        ]
    }

    /// Lightweight `limit=1&format=keys` check matching `pending()` exclusion filters.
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
        Ok(parse_total_results(&resp).unwrap_or(0))
    }

    /// Lists all pending inbox items across paginated Zotero responses, skipping items already
    /// carrying `done_tag` or `failed_tag`, deduplicating by item key.
    pub fn pending(&self) -> Result<Vec<InboxItem>, NetError> {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        let mut start = 0usize;
        for _ in 0..MAX_ZOTERO_PAGES {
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
            let total = parse_total_results(&resp);
            self.collect_pending_batch(batch, &mut seen, &mut items)?;
            start += batch_len;
            let done = match total {
                Some(t) => batch_len == 0 || start >= t,
                None => batch_len < 100,
            };
            if done {
                return Ok(items);
            }
        }
        Ok(items)
    }

    fn collect_pending_batch(
        &self,
        batch: Vec<RawZoteroItem>,
        seen: &mut HashSet<String>,
        out: &mut Vec<InboxItem>,
    ) -> Result<(), NetError> {
        for raw in batch {
            if !seen.insert(raw.key.clone()) {
                continue;
            }
            let tags = extract_tags(&raw.data)?;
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
        Ok(())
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
        let auth = self.auth_headers();

        for attempt in 0..=Limits::ZOTERO_412_RETRIES {
            let next_tags = build_next_tags(&item.tags, &self.cfg.inbox_tag, target_tag);
            let payload = serde_json::to_vec(&PatchTagsBody { tags: &next_tags })
                .map_err(|e| NetError::Parse(e.to_string()))?;
            let ver_str = item.version.to_string();
            let headers = [
                auth[0],
                auth[1],
                ("If-Unmodified-Since-Version", ver_str.as_str()),
            ];
            let resp = self
                .client
                .patch_json_bounded(&item_url, &headers, &payload, 256 * 1024)?;

            if matches!(resp.status, 200 | 204) {
                item.tags = next_tags;
                if let Some(v) = resp
                    .header("last-modified-version")
                    .and_then(|s| s.trim().parse::<u64>().ok())
                {
                    item.version = v;
                }
                return Ok(());
            }
            if resp.status == 412 && attempt < Limits::ZOTERO_412_RETRIES {
                debug!(item_key = %item.key, attempt, "Zotero 412 conflict; refetching version");
                self.refresh_item(&item_url, item)?;
                continue;
            }
            if resp.status == 412 {
                return Err(NetError::ConflictRetriesExceeded {
                    item_key: item.key.clone(),
                });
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
        if fresh.key != item.key {
            return Err(NetError::Parse(format!(
                "Zotero refresh key mismatch: expected {}, got {}",
                item.key, fresh.key
            )));
        }
        item.version = fresh.version;
        item.tags = extract_tags(&fresh.data)?;
        Ok(())
    }
}
