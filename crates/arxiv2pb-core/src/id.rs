//! Strict, boundary-anchored arXiv / alphaXiv identifier parser and newtype.

use std::fmt;

use thiserror::Error;

const ARCHIVES: &[&str] = &[
    "acc-phys", "adap-org", "alg-geom", "ao-sci", "astro-ph", "atom-ph", "bayes-an", "chao-dyn",
    "chem-ph", "cmp-lg", "comp-gas", "cond-mat", "cs", "dg-ga", "funct-an", "gr-qc", "hep-ex",
    "hep-lat", "hep-ph", "hep-th", "math", "math-ph", "mtrl-th", "nlin", "nucl-ex", "nucl-th",
    "patt-sol", "physics", "plasm-ph", "q-alg", "q-bio", "q-fin", "quant-ph", "solv-int", "stat",
    "supr-con",
];

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid arXiv identifier: {0:?}")]
pub struct InvalidArxivId(pub String);

/// Validated, normalized arXiv identifier (e.g. `1706.03762`, `2401.12345v2`, `hep-th/9901001`).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ArxivId {
    full: String,
    base_len: usize,
    version: Option<u32>,
}

impl ArxivId {
    /// Parses an arXiv ID from a bare ID, arXiv/ar5iv/alphaXiv URL, `10.48550/arXiv.*` DOI,
    /// or `arXiv:...` citation string.
    pub fn parse(raw: &str) -> Result<Self, InvalidArxivId> {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(InvalidArxivId(raw.to_owned()));
        }

        if let Some(id) = parse_url_candidate(trimmed) {
            return Ok(id);
        }
        if let Some(id) = parse_doi_candidate(trimmed) {
            return Ok(id);
        }
        if let Some(id) = parse_prefixed_candidate(trimmed) {
            return Ok(id);
        }
        if let Some(id) = parse_bare_id(trimmed) {
            return Ok(id);
        }

        Err(InvalidArxivId(raw.to_owned()))
    }

    /// Scans free-form text (such as Zotero `extra` fields) and returns the first valid arXiv ID.
    #[must_use]
    pub fn find_in_text(text: &str) -> Option<Self> {
        if let Ok(id) = Self::parse(text) {
            return Some(id);
        }
        for line in text.lines() {
            let trimmed_line = line.trim();
            if let Ok(id) = Self::parse(trimmed_line) {
                return Some(id);
            }
            for token in trimmed_line.split_whitespace() {
                let clean = token.trim_matches(|c: char| {
                    matches!(c, ',' | ';' | '.' | '(' | ')' | '[' | ']' | '<' | '>')
                });
                if let Ok(id) = Self::parse(clean) {
                    return Some(id);
                }
            }
        }
        None
    }

    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.full
    }

    #[must_use]
    pub fn base(&self) -> &str {
        &self.full[..self.base_len]
    }

    #[must_use]
    pub fn version(&self) -> Option<u32> {
        self.version
    }

    #[must_use]
    pub fn abs_url(&self) -> String {
        format!("https://arxiv.org/abs/{}", self.full)
    }
}

impl fmt::Display for ArxivId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.full)
    }
}

fn strip_scheme(s: &str) -> Option<&str> {
    strip_ascii_prefix_ignore_case(s, "https://")
        .or_else(|| strip_ascii_prefix_ignore_case(s, "http://"))
}

fn strip_ascii_prefix_ignore_case<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let len = prefix.len();
    if s.len() >= len && s.is_char_boundary(len) && s[..len].eq_ignore_ascii_case(prefix) {
        Some(&s[len..])
    } else {
        None
    }
}

fn parse_url_candidate(s: &str) -> Option<ArxivId> {
    let rest = strip_scheme(s).unwrap_or(s);
    let slash_idx = rest.find('/')?;
    let host = rest[..slash_idx].to_ascii_lowercase();
    let path_and_q = &rest[slash_idx + 1..];
    let path = path_and_q.split(['?', '#']).next().unwrap_or(path_and_q);

    if matches!(
        host.as_str(),
        "arxiv.org"
            | "www.arxiv.org"
            | "export.arxiv.org"
            | "ar5iv.org"
            | "www.ar5iv.org"
            | "ar5iv.labs.arxiv.org"
    ) {
        for prefix in ["abs/", "pdf/", "html/", "format/", "src/"] {
            if let Some(after) = path.strip_prefix(prefix) {
                let candidate = after.strip_suffix(".pdf").unwrap_or(after);
                return parse_bare_id(candidate.trim_end_matches('/'));
            }
        }
        return None;
    }

    if matches!(host.as_str(), "alphaxiv.org" | "www.alphaxiv.org") {
        // alphaxiv.org/{abs,overview,pdf,...}/<id>
        let tail = path.split_once('/').map_or(path, |(_, t)| t);
        let candidate = tail.strip_suffix(".pdf").unwrap_or(tail);
        return parse_bare_id(candidate.trim_end_matches('/'));
    }

    if matches!(host.as_str(), "doi.org" | "dx.doi.org") {
        return parse_doi_candidate(path);
    }

    None
}

fn parse_doi_candidate(s: &str) -> Option<ArxivId> {
    let without_doi = strip_ascii_prefix_ignore_case(s, "doi:").map_or(s, str::trim_start);
    let after = strip_ascii_prefix_ignore_case(without_doi, "10.48550/arxiv.")?;
    parse_bare_id(after.trim_end_matches('/'))
}

fn parse_prefixed_candidate(s: &str) -> Option<ArxivId> {
    let after = strip_ascii_prefix_ignore_case(s, "arxiv:")?.trim_start();
    // Allow optional trailing subject classification like `arXiv:2401.12345 [cs.CL]`.
    let candidate = match after.split_once(' ') {
        Some((head, tail)) if tail.trim().starts_with('[') && tail.trim().ends_with(']') => head,
        Some(_) => return None,
        None => after,
    };
    parse_bare_id(candidate)
}

fn parse_bare_id(s: &str) -> Option<ArxivId> {
    if s.is_empty() || s.contains(char::is_whitespace) {
        return None;
    }
    parse_new_style(s).or_else(|| parse_old_style(s))
}

fn parse_version_suffix(s: &str) -> Option<(usize, Option<u32>)> {
    if s.is_empty() {
        return Some((0, None));
    }
    let rest = s.strip_prefix('v')?;
    if rest.is_empty() || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: u32 = rest.parse().ok()?;
    if v == 0 {
        return None;
    }
    Some((s.len(), Some(v)))
}

fn valid_yymm(bytes: &[u8]) -> bool {
    if bytes.len() != 4 || !bytes.iter().all(u8::is_ascii_digit) {
        return false;
    }
    let mm = (bytes[2] - b'0') * 10 + (bytes[3] - b'0');
    (1..=12).contains(&mm)
}

fn parse_new_style(s: &str) -> Option<ArxivId> {
    // Must be YYMM.NNNN or YYMM.NNNNN + optional vN, nothing else.
    let (yymm, rest) = s.split_once('.')?;
    if !valid_yymm(yymm.as_bytes()) {
        return None;
    }
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(4..=5).contains(&digits_len) {
        return None;
    }
    let tail = &rest[digits_len..];
    let (_, version) = parse_version_suffix(tail)?;
    let base_len = yymm.len() + 1 + digits_len;
    Some(ArxivId {
        full: s.to_owned(),
        base_len,
        version,
    })
}

fn parse_old_style(s: &str) -> Option<ArxivId> {
    // archive(.XX)?/YYMMNNN(vN)?
    let (cat, num_and_ver) = s.split_once('/')?;
    let archive_ok = match cat.split_once('.') {
        Some((arch, subj)) => {
            ARCHIVES.contains(&arch)
                && subj.len() == 2
                && subj.bytes().all(|b| b.is_ascii_uppercase())
        }
        None => ARCHIVES.contains(&cat),
    };
    if !archive_ok {
        return None;
    }
    let digits_len = num_and_ver.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len != 7 {
        return None;
    }
    if !valid_yymm(&num_and_ver.as_bytes()[..4]) {
        return None;
    }
    let tail = &num_and_ver[7..];
    let (_, version) = parse_version_suffix(tail)?;
    let base_len = cat.len() + 1 + 7;
    Some(ArxivId {
        full: s.to_owned(),
        base_len,
        version,
    })
}
