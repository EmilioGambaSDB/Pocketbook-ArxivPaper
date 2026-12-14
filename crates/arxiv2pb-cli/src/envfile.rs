//! Minimal `.env` loader and config reader without mutating process environment (`#![forbid(unsafe_code)]`).
//!
//! Existing environment variables always take precedence over `.env` values.

use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::Path;

use arxiv2pb_net::{LibraryType, SmtpConfig, ZoteroConfig};
use secrecy::SecretString;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError(pub String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Lookup view combining `std::env::var` (highest precedence) with a parsed `.env` file.
#[derive(Debug, Default)]
pub struct EnvMap {
    dotenv: HashMap<String, String>,
}

impl EnvMap {
    /// Loads key/value pairs from `path` if it exists and is a regular file.
    #[must_use]
    pub fn load_dotenv(path: &Path) -> Self {
        let mut dotenv = HashMap::new();
        if !path.is_file() {
            return Self { dotenv };
        }
        let Ok(content) = fs::read_to_string(path) else {
            return Self { dotenv };
        };
        for raw_line in content.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((raw_key, raw_val)) = line.split_once('=') else {
                continue;
            };
            let key = raw_key
                .trim()
                .strip_prefix("export ")
                .map_or_else(|| raw_key.trim(), str::trim);
            if key.is_empty() {
                continue;
            }
            let val = strip_matching_quotes(raw_val.trim());
            dotenv
                .entry(key.to_owned())
                .or_insert_with(|| val.to_owned());
        }
        Self { dotenv }
    }

    /// Reads `name` from the process environment first, falling back to `.env`.
    /// Empty strings are treated as unset.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<String> {
        if let Ok(v) = std::env::var(name)
            && !v.is_empty()
        {
            return Some(v);
        }
        self.dotenv.get(name).filter(|v| !v.is_empty()).cloned()
    }

    pub fn require(&self, name: &str) -> Result<String, ConfigError> {
        self.get(name).ok_or_else(|| {
            ConfigError(format!(
                "Missing setting {name} (set it in the environment, a GitHub secret, or .env)"
            ))
        })
    }

    pub fn smtp_config(&self) -> Result<SmtpConfig, ConfigError> {
        let host = self.require("SMTP_HOST")?;
        let port = match self.get("SMTP_PORT") {
            Some(raw) => raw.parse::<u16>().map_err(|_| {
                ConfigError(format!("Invalid SMTP_PORT {raw:?}: expected 1..=65535"))
            })?,
            None => 587,
        };
        let username = self.require("SMTP_USERNAME")?;
        let password = SecretString::from(self.require("SMTP_PASSWORD")?);
        let sender = self.get("SMTP_FROM").unwrap_or_else(|| username.clone());
        let recipient = self.require("POCKETBOOK_EMAIL")?;
        Ok(SmtpConfig {
            host,
            port,
            username,
            password,
            sender,
            recipient,
        })
    }

    pub fn zotero_config(&self) -> Result<ZoteroConfig, ConfigError> {
        let api_key = SecretString::from(self.require("ZOTERO_API_KEY")?);
        let (library_type, library_id) = match self.get("ZOTERO_GROUP_ID") {
            Some(group_id) => (LibraryType::Groups, group_id),
            None => (LibraryType::Users, self.require("ZOTERO_USER_ID")?),
        };
        let mut cfg = ZoteroConfig::production(api_key, library_type, library_id);
        if let Some(tag) = self.get("ZOTERO_INBOX_TAG") {
            cfg.inbox_tag = tag;
        }
        if let Some(tag) = self.get("ZOTERO_DONE_TAG") {
            cfg.done_tag = tag;
        }
        if let Some(tag) = self.get("ZOTERO_FAILED_TAG") {
            cfg.failed_tag = tag;
        }
        cfg.collection = self.get("ZOTERO_COLLECTION");
        Ok(cfg)
    }
}

fn strip_matching_quotes(val: &str) -> &str {
    if val.len() >= 2
        && ((val.starts_with('"') && val.ends_with('"'))
            || (val.starts_with('\'') && val.ends_with('\'')))
    {
        &val[1..val.len() - 1]
    } else {
        val
    }
}
