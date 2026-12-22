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
        let s = raw.trim();
        if s.is_empty() {
            return Err(InvalidArxivId(raw.to_owned()));
        }
        parse_url_candidate(s)
            .or_else(|| parse_doi_candidate(s))
            .or_else(|| parse_prefixed_candidate(s))
            .or_else(|| parse_bare_id(s))
            .ok_or_else(|| InvalidArxivId(raw.to_owned()))
    }

    /// Scans free-form text (such as Zotero `extra` fields) and returns the first valid arXiv ID.
    #[must_use]
    pub fn find_in_text(text: &str) -> Option<Self> {
        if let Ok(id) = Self::parse(text) {
            return Some(id);
        }
        for line in text.lines().map(str::trim) {
            if let Ok(id) = Self::parse(line) {
                return Some(id);
            }
            for token in line.split_whitespace() {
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

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix)).then(|| &s[n..])
}

fn parse_url_candidate(s: &str) -> Option<ArxivId> {
    let rest = strip_ascii_prefix_ci(s, "https://")
        .or_else(|| strip_ascii_prefix_ci(s, "http://"))
        .unwrap_or(s);
    let (host_raw, path_and_q) = rest.split_once('/')?;
    let host = host_raw.to_ascii_lowercase();
    let path = path_and_q.split(['?', '#']).next().unwrap_or(path_and_q);

    match host.as_str() {
        "arxiv.org"
        | "www.arxiv.org"
        | "export.arxiv.org"
        | "ar5iv.org"
        | "www.ar5iv.org"
        | "ar5iv.labs.arxiv.org" => {
            let after = ["abs/", "pdf/", "html/", "format/", "src/"]
                .into_iter()
                .find_map(|p| path.strip_prefix(p))?;
            parse_bare_id(strip_pdf_and_slash(after))
        }
        "alphaxiv.org" | "www.alphaxiv.org" => {
            let trimmed = strip_pdf_and_slash(path);
            parse_bare_id(trimmed).or_else(|| {
                let (_, tail) = trimmed.split_once('/')?;
                parse_bare_id(tail)
            })
        }
        "doi.org" | "dx.doi.org" => parse_doi_candidate(path),
        _ => None,
    }
}

fn strip_pdf_and_slash(raw: &str) -> &str {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.len() >= 4
        && trimmed.is_char_boundary(trimmed.len() - 4)
        && trimmed[trimmed.len() - 4..].eq_ignore_ascii_case(".pdf")
    {
        &trimmed[..trimmed.len() - 4]
    } else {
        trimmed
    }
}

fn parse_doi_candidate(s: &str) -> Option<ArxivId> {
    let no_frag = s.split(['?', '#']).next().unwrap_or(s);
    let no_doi = strip_ascii_prefix_ci(no_frag, "doi:").map_or(no_frag, str::trim_start);
    let after = strip_ascii_prefix_ci(no_doi, "10.48550/arxiv.")?;
    parse_bare_id(after.trim_end_matches('/'))
}

fn parse_prefixed_candidate(s: &str) -> Option<ArxivId> {
    let after = strip_ascii_prefix_ci(s, "arxiv:")?.trim_start();
    // Allow optional trailing subject classification like `arXiv:2401.12345 [cs.CL]`.
    let candidate = match after.split_once(|c: char| c.is_ascii_whitespace()) {
        Some((head, tail)) => {
            let cat = tail.trim();
            let inner = cat.strip_prefix('[').and_then(|t| t.strip_suffix(']'))?;
            if inner.is_empty()
                || inner.contains(|c: char| c.is_whitespace() || matches!(c, '[' | ']'))
            {
                return None;
            }
            head
        }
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

fn parse_version_suffix(s: &str) -> Result<Option<u32>, ()> {
    if s.is_empty() {
        return Ok(None);
    }
    let digits = s.strip_prefix('v').ok_or(())?;
    if digits.is_empty() || digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(());
    }
    let v: u32 = digits.parse().map_err(|_| ())?;
    Ok(Some(v))
}

fn valid_yymm(bytes: &[u8]) -> bool {
    bytes.len() == 4
        && bytes.iter().all(u8::is_ascii_digit)
        && (1..=12).contains(&((bytes[2] - b'0') * 10 + (bytes[3] - b'0')))
}

fn parse_new_style(s: &str) -> Option<ArxivId> {
    let (yymm, rest) = s.split_once('.')?;
    if !valid_yymm(yymm.as_bytes()) {
        return None;
    }
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !(4..=5).contains(&n) {
        return None;
    }
    let version = parse_version_suffix(&rest[n..]).ok()?;
    Some(ArxivId {
        full: s.to_owned(),
        base_len: yymm.len() + 1 + n,
        version,
    })
}

fn parse_old_style(s: &str) -> Option<ArxivId> {
    let (cat, rest) = s.split_once('/')?;
    let archive_ok = match cat.split_once('.') {
        Some((arch, subj)) => {
            ARCHIVES.contains(&arch)
                && subj.len() == 2
                && subj.bytes().all(|b| b.is_ascii_uppercase())
        }
        None => ARCHIVES.contains(&cat),
    };
    let n = rest.bytes().take_while(u8::is_ascii_digit).count();
    if !archive_ok || n != 7 || !valid_yymm(&rest.as_bytes()[..4]) {
        return None;
    }
    let version = parse_version_suffix(&rest[7..]).ok()?;
    Some(ArxivId {
        full: s.to_owned(),
        base_len: cat.len() + 1 + 7,
        version,
    })
}
