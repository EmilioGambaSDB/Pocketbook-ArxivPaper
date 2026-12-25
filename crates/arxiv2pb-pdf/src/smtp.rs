//! Environment-variable SMTP configuration loader for `--send`.

use arxiv2pb_net::SmtpConfig;
use secrecy::SecretString;

pub(crate) fn load_smtp_from_env() -> Result<SmtpConfig, String> {
    let host = require_env("SMTP_HOST")?;
    let port = match opt_env("SMTP_PORT")? {
        Some(raw) => raw
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|&p| p != 0)
            .ok_or_else(|| format!("Invalid SMTP_PORT {raw:?}: expected 1..=65535"))?,
        None => 587,
    };
    let username = require_env("SMTP_USERNAME")?;
    let password = SecretString::from(require_env("SMTP_PASSWORD")?);
    let sender = opt_env("SMTP_FROM")?
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| username.clone());
    let recipient = require_env("POCKETBOOK_EMAIL")?;
    Ok(SmtpConfig {
        host,
        port,
        username,
        password,
        sender,
        recipient,
    })
}

fn opt_env(name: &str) -> Result<Option<String>, String> {
    let Some(val) = std::env::var(name).ok().filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if val.contains(['\0', '\r', '\n']) {
        return Err(format!(
            "Invalid setting {name}: contains forbidden control characters"
        ));
    }
    Ok(Some(val))
}

fn require_env(name: &str) -> Result<String, String> {
    opt_env(name)?
        .ok_or_else(|| format!("Missing environment variable {name} (required for --send)"))
}
