//! Symlink-safe, base-confined local image loader combined with optional remote `PublicImageFetcher`.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use arxiv2pb_core::{FigureFetchError, FigureFetcher, Limits};
use arxiv2pb_net::PublicImageFetcher;

use crate::output::{FileReadErr, read_verified_file_bounded, verify_same_regular_file};

/// Resolves relative figure paths strictly inside `base_dir` (refusing symlinks and traversal)
/// and optionally routes `http://`/`https://` URLs through [`PublicImageFetcher`].
pub(crate) struct HybridFigureFetcher<'a> {
    base_dir: PathBuf,
    remote: Option<PublicImageFetcher<'a>>,
}

impl<'a> HybridFigureFetcher<'a> {
    pub(crate) fn new(base_dir: &Path, remote: Option<PublicImageFetcher<'a>>) -> io::Result<Self> {
        let canonical = fs::canonicalize(base_dir)?;
        if !fs::metadata(&canonical)?.is_dir() {
            return Err(io::Error::new(
                ErrorKind::NotADirectory,
                format!(
                    "figure base path is not a directory: {}",
                    base_dir.display()
                ),
            ));
        }
        Ok(Self {
            base_dir: canonical,
            remote,
        })
    }

    fn read_local_figure(&self, raw: &str) -> Result<Vec<u8>, FigureFetchError> {
        let label = safe_display(raw);
        let segments = parse_safe_rel_segments(raw, &label)?;
        let (path, lmeta) = walk_no_symlinks(&self.base_dir, &segments, &label)?;
        let canon = fs::canonicalize(&path)
            .map_err(|e| FigureFetchError::Failed(format!("canonicalize {label}: {e}")))?;
        if !canon.starts_with(&self.base_dir) {
            return Err(blocked(&label, "local figure escapes base directory"));
        }
        let cmeta = fs::symlink_metadata(&canon)
            .map_err(|e| FigureFetchError::Failed(format!("stat {label}: {e}")))?;
        verify_same_regular_file(&lmeta, &cmeta, &label).map_err(map_read_err)?;
        read_verified_file_bounded(&path, &lmeta, Limits::MAX_FIGURE_BYTES, &label)
            .map_err(map_read_err)
    }
}

impl FigureFetcher for HybridFigureFetcher<'_> {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        let (mut remote_indices, mut remote_urls) = (Vec::new(), Vec::new());
        for (idx, url) in urls.iter().enumerate() {
            if is_http_url(url) {
                if self.remote.is_some() {
                    remote_indices.push(idx);
                    remote_urls.push(url.clone());
                } else {
                    on_item(
                        idx,
                        Err(FigureFetchError::BlockedHost("offline mode".to_owned())),
                    );
                }
            } else {
                on_item(idx, self.read_local_figure(url));
            }
        }
        if let Some(remote) = &self.remote
            && !remote_urls.is_empty()
        {
            remote.fetch_streaming(&remote_urls, &mut |r_idx, res| {
                if let Some(&orig_idx) = remote_indices.get(r_idx) {
                    on_item(orig_idx, res);
                }
            });
        }
    }
}

fn is_http_url(raw: &str) -> bool {
    let t = raw.trim_start();
    t.get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case("http://"))
        || t.get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
}

fn has_uri_scheme(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.first().is_none_or(|b| !b.is_ascii_alphabetic()) {
        return false;
    }
    for &b in &bytes[1..] {
        if b == b':' {
            return true;
        }
        if !(b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.')) {
            return false;
        }
    }
    false
}

fn parse_safe_rel_segments(raw: &str, label: &str) -> Result<Vec<String>, FigureFetchError> {
    if raw.contains(['\0', '\\']) {
        return Err(blocked(label, "forbidden character in local figure path"));
    }
    let stripped = raw.split(['?', '#']).next().unwrap_or(raw);
    if stripped.is_empty() || stripped.starts_with('/') || has_uri_scheme(stripped) {
        return Err(blocked(label, "non-relative local figure path"));
    }
    let mut segments = Vec::new();
    for piece in stripped.split('/') {
        if piece.is_empty() {
            return Err(blocked(label, "empty segment in local figure path"));
        }
        if piece == "." {
            continue;
        }
        if piece == ".." {
            return Err(blocked(label, "parent traversal in local figure path"));
        }
        let decoded = percent_decode_segment(piece, label)?;
        let mut comps = Path::new(&decoded).components();
        let ok = !decoded.is_empty()
            && decoded != "."
            && decoded != ".."
            && matches!(
                (comps.next(), comps.next()),
                (Some(Component::Normal(_)), None)
            );
        if !ok {
            return Err(blocked(label, "invalid segment in local figure path"));
        }
        segments.push(decoded);
    }
    if segments.is_empty() {
        return Err(blocked(label, "empty local figure path"));
    }
    Ok(segments)
}

fn percent_decode_segment(seg: &str, label: &str) -> Result<String, FigureFetchError> {
    let bytes = seg.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0usize);
    while i < bytes.len() {
        let b = if bytes[i] == b'%' {
            let (Some(&h1), Some(&h2)) = (bytes.get(i + 1), bytes.get(i + 2)) else {
                return Err(blocked(label, "invalid percent-encoding in figure path"));
            };
            let (Some(hi), Some(lo)) = (hex_val(h1), hex_val(h2)) else {
                return Err(blocked(label, "invalid percent-encoding in figure path"));
            };
            i += 3;
            (hi << 4) | lo
        } else {
            i += 1;
            bytes[i - 1]
        };
        if matches!(b, b'\0' | b'/' | b'\\') {
            return Err(blocked(label, "forbidden encoded character in figure path"));
        }
        out.push(b);
    }
    String::from_utf8(out).map_err(|_| blocked(label, "non-UTF-8 local figure path"))
}

const fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn walk_no_symlinks(
    base_dir: &Path,
    segments: &[String],
    label: &str,
) -> Result<(PathBuf, fs::Metadata), FigureFetchError> {
    let mut cur = base_dir.to_path_buf();
    let last_idx = segments.len() - 1;
    let mut last_meta = None;
    for (idx, seg) in segments.iter().enumerate() {
        cur.push(seg);
        let lmeta = fs::symlink_metadata(&cur)
            .map_err(|e| FigureFetchError::Failed(format!("stat {label}: {e}")))?;
        if lmeta.file_type().is_symlink() {
            return Err(blocked(label, "symlink refused in local figure path"));
        }
        if idx < last_idx && !lmeta.is_dir() {
            return Err(FigureFetchError::Failed(format!(
                "local figure parent is not a directory: {label}"
            )));
        }
        if idx == last_idx {
            if !lmeta.is_file() {
                return Err(FigureFetchError::Failed(format!(
                    "local figure is not a regular file: {label}"
                )));
            }
            last_meta = Some(lmeta);
        }
    }
    let meta = last_meta.ok_or_else(|| blocked(label, "empty local figure path"))?;
    Ok((cur, meta))
}

fn map_read_err(err: FileReadErr) -> FigureFetchError {
    match err {
        FileReadErr::Changed(msg) => FigureFetchError::BlockedHost(msg),
        FileReadErr::Failed(msg) => FigureFetchError::Failed(msg),
    }
}

fn blocked(label: &str, reason: &str) -> FigureFetchError {
    FigureFetchError::BlockedHost(format!("{reason}: {label}"))
}

fn safe_display(raw: &str) -> String {
    raw.chars().filter(|c| !c.is_control()).take(200).collect()
}
