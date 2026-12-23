//! Zotero API v3 configuration, payload types, URL-segment encoding, and arXiv ID extraction.

use arxiv2pb_core::ArxivId;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use secrecy::SecretString;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const ZOTERO_API_BASE: &str = "https://api.zotero.org";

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
pub(super) struct RawZoteroItem {
    pub(super) key: String,
    pub(super) version: u64,
    pub(super) data: Value,
}

#[derive(Debug, Serialize)]
pub(super) struct PatchTagsBody<'a> {
    pub(super) tags: &'a [ZoteroTag],
}

pub(super) fn extract_tags(data: &Value) -> Result<Vec<ZoteroTag>, crate::policy::NetError> {
    match data.get("tags") {
        None | Some(Value::Null) => Ok(Vec::new()),
        Some(v) => Vec::<ZoteroTag>::deserialize(v)
            .map_err(|e| crate::policy::NetError::Parse(format!("malformed Zotero tags: {e}"))),
    }
}

pub(super) fn extract_arxiv_id_from_zotero_data(data: &Value) -> Option<ArxivId> {
    const FIELDS: &[&str] = &["archiveID", "url", "DOI", "extra"];
    FIELDS
        .iter()
        .filter_map(|field| data.get(*field).and_then(Value::as_str))
        .find_map(ArxivId::find_in_text)
}

pub(super) fn encode_seg(raw: &str) -> String {
    utf8_percent_encode(raw, PATH_SEG_ENCODE_SET).to_string()
}

pub(super) fn encode_query(raw: &str) -> String {
    utf8_percent_encode(raw, QUERY_ENCODE_SET).to_string()
}

pub(super) fn encode_tag_value(tag: &str) -> String {
    let escaped = if let Some(rest) = tag.strip_prefix('-') {
        format!("\\-{rest}")
    } else {
        tag.to_owned()
    };
    encode_query(&escaped)
}

pub(super) fn parse_total_results(resp: &crate::policy::HttpResponse) -> Option<usize> {
    resp.header("total-results")
        .and_then(|v| v.trim().parse::<usize>().ok())
}

pub(super) fn build_next_tags(
    current: &[ZoteroTag],
    inbox_tag: &str,
    target_tag: &str,
) -> Vec<ZoteroTag> {
    let mut next: Vec<ZoteroTag> = current
        .iter()
        .filter(|t| t.tag != inbox_tag)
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
