//! Config reader combining process environment (highest precedence) with `.env`.

use std::collections::HashMap;
use std::fmt;
use std::path::Path;

use arxiv2pb_net::{LibraryType, SmtpConfig, ZoteroConfig};
use secrecy::SecretString;

use crate::dotenv::load_dotenv_map;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ConfigError(pub(crate) String);

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for ConfigError {}

/// Lookup view combining `std::env::var` (highest precedence) with a parsed `.env` file.
#[derive(Default)]
pub(crate) struct EnvMap {
    dotenv: HashMap<String, String>,
}

impl fmt::Debug for EnvMap {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut keys: Vec<&str> = self.dotenv.keys().map(String::as_str).collect();
        keys.sort_unstable();
        f.debug_struct("EnvMap").field("keys", &keys).finish()
    }
}

impl EnvMap {
    /// Loads key/value pairs from `path` if it exists; rejects symlinks, non-files, and > 64 KiB.
    pub(crate) fn load_dotenv(path: &Path) -> Result<Self, ConfigError> {
        Ok(Self {
            dotenv: load_dotenv_map(path)?,
        })
    }

    pub(crate) fn get_checked(&self, name: &str) -> Result<Option<String>, ConfigError> {
        let val = std::env::var(name)
            .ok()
            .filter(|v| !v.is_empty())
            .or_else(|| self.dotenv.get(name).filter(|v| !v.is_empty()).cloned());
        if let Some(ref s) = val
            && s.contains(['\0', '\r', '\n'])
        {
            return Err(ConfigError(format!(
                "Invalid setting {name}: contains forbidden control characters"
            )));
        }
        Ok(val)
    }

    fn get_trimmed(&self, name: &str) -> Result<Option<String>, ConfigError> {
        Ok(self
            .get_checked(name)?
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty()))
    }

    pub(crate) fn require(&self, name: &str) -> Result<String, ConfigError> {
        self.get_checked(name)?.ok_or_else(|| {
            ConfigError(format!(
                "Missing setting {name} (set it in the environment, a GitHub secret, or .env)"
            ))
        })
    }

    pub(crate) fn smtp_config(&self) -> Result<SmtpConfig, ConfigError> {
        let host = self.require("SMTP_HOST")?;
        let port = match self.get_checked("SMTP_PORT")? {
            Some(raw) => match raw.trim().parse::<u16>() {
                Ok(p) if p != 0 => p,
                _ => {
                    return Err(ConfigError(format!(
                        "Invalid SMTP_PORT {raw:?}: expected 1..=65535"
                    )));
                }
            },
            None => 587,
        };
        let username = self.require("SMTP_USERNAME")?;
        let password = SecretString::from(self.require("SMTP_PASSWORD")?);
        let sender = self
            .get_trimmed("SMTP_FROM")?
            .unwrap_or_else(|| username.clone());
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

    pub(crate) fn zotero_config(&self) -> Result<ZoteroConfig, ConfigError> {
        let api_key = SecretString::from(self.require("ZOTERO_API_KEY")?);
        let (library_type, library_id) = match self.get_trimmed("ZOTERO_GROUP_ID")? {
            Some(group_id) => (LibraryType::Groups, group_id),
            None => (
                LibraryType::Users,
                self.get_trimmed("ZOTERO_USER_ID")?.ok_or_else(|| {
                    ConfigError("Missing setting ZOTERO_USER_ID (set it in the environment, a GitHub secret, or .env)".to_owned())
                })?,
            ),
        };
        let mut cfg = ZoteroConfig::production(api_key, library_type, library_id);
        if let Some(tag) = self.get_trimmed("ZOTERO_INBOX_TAG")? {
            cfg.inbox_tag = tag;
        }
        if let Some(tag) = self.get_trimmed("ZOTERO_DONE_TAG")? {
            cfg.done_tag = tag;
        }
        if let Some(tag) = self.get_trimmed("ZOTERO_FAILED_TAG")? {
            cfg.failed_tag = tag;
        }
        cfg.collection = self.get_trimmed("ZOTERO_COLLECTION")?;
        Ok(cfg)
    }
}
