//! Unified document identifier covering arXiv papers and local HTML/PDF inputs.

use std::fmt;

use crate::id::ArxivId;

const MAX_LOCAL_SLUG_LEN: usize = 80;

/// Kind of locally supplied document converted without an arXiv identifier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LocalDocKind {
    Html,
    Pdf,
}

impl LocalDocKind {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Html => "Local HTML",
            Self::Pdf => "Local PDF",
        }
    }

    #[must_use]
    pub const fn slug(self) -> &'static str {
        match self {
            Self::Html => "html",
            Self::Pdf => "pdf",
        }
    }
}

/// Stable identifier for either a remote arXiv paper or a local document.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum DocumentId {
    Arxiv(ArxivId),
    Local {
        slug: String,
        kind: LocalDocKind,
        digest_hex: String,
    },
}

impl DocumentId {
    /// Constructs a deterministic identifier for a local HTML or PDF document.
    #[must_use]
    pub fn local(raw_stem: &str, kind: LocalDocKind, content_bytes: &[u8]) -> Self {
        Self::Local {
            slug: sanitize_local_slug(raw_stem),
            kind,
            digest_hex: fnv1a_64_hex(kind.slug().as_bytes(), content_bytes),
        }
    }

    /// Stable URI used in EPUB `dc:identifier` and `dtb:uid`.
    #[must_use]
    pub fn identifier_uri(&self) -> String {
        match self {
            Self::Arxiv(id) => format!("arxiv:{}", id.as_str()),
            Self::Local {
                kind, digest_hex, ..
            } => format!("urn:arxiv2pb:local:{}:{digest_hex}", kind.slug()),
        }
    }

    /// Short header badge displayed on covers and chapter front banners.
    #[must_use]
    pub fn banner_label(&self) -> String {
        match self {
            Self::Arxiv(id) => format!("arXiv:{}", id.as_str()),
            Self::Local { kind, .. } => kind.label().to_owned(),
        }
    }

    /// Fallback display title when document metadata omits a title.
    #[must_use]
    pub fn fallback_title(&self) -> &str {
        match self {
            Self::Arxiv(id) => id.as_str(),
            Self::Local { slug, .. } => slug,
        }
    }

    /// Safe filename fallback stem when title/author sanitization yields empty or reserved text.
    #[must_use]
    pub fn filename_fallback(&self) -> String {
        match self {
            Self::Arxiv(id) => id.base().replace('/', "_"),
            Self::Local {
                slug, digest_hex, ..
            } => format!("{slug}_{digest_hex}"),
        }
    }

    /// Unique disambiguator suitable for temporary files or cache keys.
    #[must_use]
    pub fn disambiguator(&self) -> String {
        match self {
            Self::Arxiv(id) => id.as_str().replace('/', "_"),
            Self::Local {
                slug, digest_hex, ..
            } => format!("{slug}_{digest_hex}"),
        }
    }

    /// Canonical arXiv abstract URL, or `None` for local documents.
    #[must_use]
    pub fn abs_url(&self) -> Option<String> {
        match self {
            Self::Arxiv(id) => Some(id.abs_url()),
            Self::Local { .. } => None,
        }
    }

    /// Publisher name for EPUB metadata, or `None` for local documents.
    #[must_use]
    pub const fn publisher(&self) -> Option<&'static str> {
        match self {
            Self::Arxiv(_) => Some("arXiv"),
            Self::Local { .. } => None,
        }
    }

    /// Underlying [`ArxivId`] if this document originates from arXiv.
    #[must_use]
    pub const fn arxiv_id(&self) -> Option<&ArxivId> {
        match self {
            Self::Arxiv(id) => Some(id),
            Self::Local { .. } => None,
        }
    }
}

impl fmt::Display for DocumentId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Arxiv(id) => f.write_str(id.as_str()),
            Self::Local { slug, .. } => f.write_str(slug),
        }
    }
}

/// Computes a domain-separated 64-bit FNV-1a hex digest (`prefix || 0xFF || data`).
#[must_use]
pub fn fnv1a_64_hex(prefix: &[u8], data: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in prefix.iter().chain(std::iter::once(&0xFFu8)).chain(data) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

fn sanitize_local_slug(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len().min(MAX_LOCAL_SLUG_LEN));
    let mut prev_dot = false;
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if out.len() >= MAX_LOCAL_SLUG_LEN {
            break;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            out.push(ch);
            prev_dot = false;
            prev_dash = false;
        } else if ch == '.' {
            if !prev_dot && !out.is_empty() {
                out.push('.');
                prev_dot = true;
                prev_dash = false;
            }
        } else if (ch == '-' || ch.is_whitespace()) && !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dot = false;
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches(|c: char| matches!(c, '.' | '-' | '_'));
    if trimmed.is_empty() || trimmed == "." || trimmed == ".." {
        "document".to_owned()
    } else {
        trimmed.to_owned()
    }
}
