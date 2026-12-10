//! Zotero Web API v3 inbox client with `SecretString` credentials, percent-encoded path segments,
//! paginated listing, and iterative HTTP 412 conflict retries capped at `Limits::ZOTERO_412_RETRIES`.

use arxiv2pb_core::{ArxivId, Limits};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use secrecy::{ExposeSecret, SecretString};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tracing::debug;

use crate::policy::{NetError, SafeHttpClient};

const ZOTERO_API_BASE: &str = "https://api.zotero.org";
const MAX_ZOTERO_JSON_BYTES: usize = 8 * 1024 * 1024;

/// Strictly encodes path segments (including `/`, `.`, `?`, `#`, `%`) so user-supplied IDs/keys
/// can never traverse URL paths.
const PATH_SEG_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_');
const QUERY_ENCODE_SET: &AsciiSet = &NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.');

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LibraryType {
    Users,
    Groups,
}

impl LibraryType {
    #[must_use]
    pub const fn as_segment(self) -> &'static str {
        match self {
            Self::Users => "users",
            Self::Groups => "groups",
        }
    }
}

/// Configuration for the Zotero inbox workflow (`api_key` is redacted in `Debug` output).
#[derive(Debug, Clone)]
pub struct ZoteroConfig {
    pub api_key: SecretString,
    pub library_type: LibraryType,
    pub library_id: String,
    pub inbox_tag: String,
    pub done_tag: String,
    pub failed_tag: String,
    pub collection: Option<String>,
    pub api_base: String,
}

impl ZoteroConfig {
    #[must_use]
    pub fn production(
        api_key: SecretString,
        library_type: LibraryType,
        library_id: String,
    ) -> Self {
        Self {
            api_key,
            library_type,
            library_id,
            inbox_tag: "to-pocketbook".to_owned(),
            done_tag: "sent-to-pocketbook".to_owned(),
            failed_tag: "pocketbook-failed".to_owned(),
            collection: None,
            api_base: ZOTERO_API_BASE.to_owned(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ZoteroTag {
    pub tag: String,
    #[serde(rename = "type", skip_serializing_if = "Option::is_none")]
    pub tag_type: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct InboxItem {
    pub key: String,
    pub version: u64,
    pub title: String,
    pub arxiv_id: Option<ArxivId>,
    pub tags: Vec<ZoteroTag>,
}

#[derive(Debug, Deserialize)]
struct RawZoteroItem {
    key: String,
    version: u64,
    data: Value,
}

#[derive(Debug, Serialize)]
struct PatchTagsBody<'a> {
    tags: &'a [ZoteroTag],
}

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
        let lib_id = encode_seg(&self.cfg.library_id);
        format!("{base}/{}/{lib_id}", self.cfg.library_type.as_segment())
    }

    fn items_top_path(&self) -> String {
        match self
            .cfg
            .collection
            .as_deref()
            .filter(|c| !c.trim().is_empty())
        {
            Some(coll) => format!(
                "{}/collections/{}/items/top",
                self.library_base(),
                encode_seg(coll.trim())
            ),
            None => format!("{}/items/top", self.library_base()),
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
        let mut raw_url = format!("{}?format=keys&limit=1", self.items_top_path());
        if self
            .cfg
            .collection
            .as_deref()
            .is_none_or(|c| c.trim().is_empty())
        {
            raw_url.push_str("&tag=");
            raw_url.push_str(&encode_query(&self.cfg.inbox_tag));
        }
        let url = self.client.parse_url(&raw_url)?;
        let resp = self
            .client
            .get_bounded(&url, &self.auth_headers(), 64 * 1024)?;
        if resp.status != 200 {
            return Err(NetError::HttpStatus {
                status: resp.status,
                url: resp.final_url,
            });
        }
        let total = resp
            .header("total-results")
            .and_then(|v| v.trim().parse::<usize>().ok())
            .unwrap_or(0);
        Ok(total)
    }

    /// Lists all pending inbox items across paginated Zotero responses, skipping items already
    /// carrying `done_tag` or `failed_tag`.
    pub fn pending(&self) -> Result<Vec<InboxItem>, NetError> {
        let mut items = Vec::new();
        let mut start = 0usize;
        let has_collection = self
            .cfg
            .collection
            .as_deref()
            .is_some_and(|c| !c.trim().is_empty());

        loop {
            let mut raw_url = format!(
                "{}?format=json&limit=100&start={start}",
                self.items_top_path()
            );
            if !has_collection {
                raw_url.push_str("&tag=");
                raw_url.push_str(&encode_query(&self.cfg.inbox_tag));
            }
            let url = self.client.parse_url(&raw_url)?;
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
                let arxiv_id = extract_arxiv_id_from_zotero_data(&raw.data);
                items.push(InboxItem {
                    key: raw.key,
                    version: raw.version,
                    title,
                    arxiv_id,
                    tags,
                });
            }

            start += batch_len;
            if batch_len == 0 || start >= total {
                return Ok(items);
            }
        }
    }

    /// Replaces `inbox_tag` with `done_tag` (when `ok`) or `failed_tag` (when `!ok`).
    /// Handles HTTP `412 Precondition Failed` conflicts iteratively (max `Limits::ZOTERO_412_RETRIES` = 2 retries).
    pub fn mark(&self, item: &mut InboxItem, ok: bool) -> Result<(), NetError> {
        let target_tag = if ok {
            &self.cfg.done_tag
        } else {
            &self.cfg.failed_tag
        };
        let item_url_str = format!("{}/items/{}", self.library_base(), encode_seg(&item.key));
        let item_url = self.client.parse_url(&item_url_str)?;

        for attempt in 0..=Limits::ZOTERO_412_RETRIES {
            let mut next_tags: Vec<ZoteroTag> = item
                .tags
                .iter()
                .filter(|t| t.tag != self.cfg.inbox_tag)
                .cloned()
                .collect();
            if !next_tags.iter().any(|t| t.tag == *target_tag) {
                next_tags.push(ZoteroTag {
                    tag: target_tag.clone(),
                    tag_type: None,
                });
            }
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

            if resp.status == 200 || resp.status == 204 {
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
                let fresh_resp =
                    self.client
                        .get_bounded(&item_url, &self.auth_headers(), 1024 * 1024)?;
                if fresh_resp.status != 200 {
                    return Err(NetError::HttpStatus {
                        status: fresh_resp.status,
                        url: fresh_resp.final_url,
                    });
                }
                let fresh: RawZoteroItem = serde_json::from_slice(&fresh_resp.body)
                    .map_err(|e| NetError::Parse(format!("Zotero refresh JSON: {e}")))?;
                item.version = fresh.version;
                item.tags = extract_tags(&fresh.data);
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
}

fn extract_tags(data: &Value) -> Vec<ZoteroTag> {
    data.get("tags")
        .and_then(|v| serde_json::from_value::<Vec<ZoteroTag>>(v.clone()).ok())
        .unwrap_or_default()
}

fn extract_arxiv_id_from_zotero_data(data: &Value) -> Option<ArxivId> {
    const FIELDS: &[&str] = &[
        "archiveID",
        "url",
        "DOI",
        "extra",
        "publicationTitle",
        "repository",
        "number",
        "attachmentURL",
    ];
    for field in FIELDS {
        if let Some(val) = data.get(*field).and_then(Value::as_str)
            && let Some(id) = ArxivId::find_in_text(val)
        {
            return Some(id);
        }
    }
    None
}

fn encode_seg(raw: &str) -> String {
    utf8_percent_encode(raw, PATH_SEG_ENCODE_SET).to_string()
}

fn encode_query(raw: &str) -> String {
    utf8_percent_encode(raw, QUERY_ENCODE_SET).to_string()
}
