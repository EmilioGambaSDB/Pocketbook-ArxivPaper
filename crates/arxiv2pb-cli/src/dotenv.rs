//! Symlink-safe, bounded `.env` file parser.

use std::collections::HashMap;
use std::fs;
use std::io::{ErrorKind, Read as _};
use std::path::Path;

use crate::envfile::ConfigError;

const MAX_DOTENV_BYTES: usize = 64 * 1024;

pub(crate) fn load_dotenv_map(path: &Path) -> Result<HashMap<String, String>, ConfigError> {
    let Some(content) = read_dotenv_bounded(path)? else {
        return Ok(HashMap::new());
    };
    let mut dotenv = HashMap::new();
    let stripped = content.strip_prefix('\u{feff}').unwrap_or(&content);
    for raw_line in stripped.lines() {
        if let Some((key, val)) = parse_dotenv_line(raw_line) {
            // Last assignment wins, matching POSIX shell `.env` semantics.
            dotenv.insert(key, val);
        }
    }
    Ok(dotenv)
}

fn read_dotenv_bounded(path: &Path) -> Result<Option<String>, ConfigError> {
    let lmeta = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(ConfigError(format!(
                "Failed to stat {}: {e}",
                path.display()
            )));
        }
    };
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(ConfigError(format!(
            "Refusing to load {}: must be a regular non-symlink file",
            path.display()
        )));
    }
    let mut file = fs::File::open(path)
        .map_err(|e| ConfigError(format!("Failed to open {}: {e}", path.display())))?;
    let fmeta = file
        .metadata()
        .map_err(|e| ConfigError(format!("Failed to stat {}: {e}", path.display())))?;
    if !fmeta.is_file() {
        return Err(ConfigError(format!(
            "Refusing to load {}: must be a regular file",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(ConfigError(format!(
                "Refusing to load {}: file changed during open",
                path.display()
            )));
        }
    }
    let mut bytes = Vec::new();
    let mut buf = [0u8; 8 * 1024];
    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| ConfigError(format!("Failed to read {}: {e}", path.display())))?;
        if n == 0 {
            break;
        }
        if bytes.len().saturating_add(n) > MAX_DOTENV_BYTES {
            return Err(ConfigError(format!(
                "Refusing to load {}: exceeds {MAX_DOTENV_BYTES} byte limit",
                path.display()
            )));
        }
        bytes.extend_from_slice(&buf[..n]);
    }
    String::from_utf8(bytes).map(Some).map_err(|_| {
        ConfigError(format!(
            "Refusing to load {}: invalid UTF-8",
            path.display()
        ))
    })
}

fn parse_dotenv_line(raw_line: &str) -> Option<(String, String)> {
    let line = raw_line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let (raw_key, raw_val) = line.split_once('=')?;
    let key_trimmed = raw_key.trim();
    let key = match key_trimmed.strip_prefix("export") {
        Some(rest) if rest.starts_with(|c: char| c.is_ascii_whitespace()) => rest.trim(),
        _ => key_trimmed,
    };
    if key.is_empty() {
        return None;
    }
    Some((key.to_owned(), parse_dotenv_value(raw_val.trim())))
}

fn parse_dotenv_value(raw: &str) -> String {
    if let Some(rest) = raw.strip_prefix('\'') {
        if let Some((inside, _)) = rest.split_once('\'') {
            return inside.to_owned();
        }
        return raw.to_owned();
    }
    if let Some(rest) = raw.strip_prefix('"') {
        return parse_double_quoted(rest).unwrap_or_else(|| raw.to_owned());
    }
    if raw.starts_with('#') {
        return String::new();
    }
    let mut prev_ws = false;
    for (idx, ch) in raw.char_indices() {
        if ch == '#' && prev_ws {
            return raw[..idx].trim_end().to_owned();
        }
        prev_ws = ch.is_ascii_whitespace();
    }
    raw.to_owned()
}

fn parse_double_quoted(rest: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(ch) = chars.next() {
        if ch == '"' {
            return Some(out);
        }
        if ch == '\\' {
            match chars.next()? {
                '"' => out.push('"'),
                '\\' => out.push('\\'),
                'n' => out.push('\n'),
                'r' => out.push('\r'),
                't' => out.push('\t'),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
        } else {
            out.push(ch);
        }
    }
    None
}
