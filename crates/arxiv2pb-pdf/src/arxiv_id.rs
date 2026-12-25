//! Explicit arXiv identifier detector for PDF metadata and page-1 text.

use arxiv2pb_core::ArxivId;

/// Returns the first arXiv identifier explicitly introduced by `arXiv:`, `arxiv.org/`,
/// `ar5iv.`, `alphaxiv.org/`, or `10.48550/arXiv.` (case-insensitive).
///
/// Bare numeric tokens such as `"See Eq. 2312.00752"` or `"v1.0"` are intentionally ignored.
pub(crate) fn find_explicit_arxiv_id(text: &str) -> Option<ArxivId> {
    let tokens: Vec<&str> = text.split_whitespace().collect();
    for (idx, raw) in tokens.iter().enumerate() {
        let tok = trim_outer_punct(raw);
        if tok.is_empty() {
            continue;
        }
        if tok.eq_ignore_ascii_case("arxiv:") {
            if let Some(next) = tokens.get(idx + 1).map(|s| trim_outer_punct(s))
                && let Ok(id) = ArxivId::parse(&format!("arXiv:{next}"))
            {
                return Some(id);
            }
            continue;
        }
        if has_explicit_prefix(tok)
            && let Ok(id) = ArxivId::parse(tok)
        {
            return Some(id);
        }
    }
    None
}

fn trim_outer_punct(s: &str) -> &str {
    s.trim_matches(|c: char| {
        matches!(
            c,
            ',' | ';' | '.' | '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\''
        )
    })
}

fn strip_ascii_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix)).then(|| &s[n..])
}

fn has_explicit_prefix(token: &str) -> bool {
    if strip_ascii_prefix_ci(token, "arxiv:").is_some() {
        return true;
    }
    let no_scheme = strip_ascii_prefix_ci(token, "https://")
        .or_else(|| strip_ascii_prefix_ci(token, "http://"))
        .unwrap_or(token);
    if is_doi_arxiv_prefix(no_scheme) {
        return true;
    }
    let no_www = strip_ascii_prefix_ci(no_scheme, "www.").unwrap_or(no_scheme);
    ["arxiv.org/", "export.arxiv.org/", "ar5iv.", "alphaxiv.org/"]
        .into_iter()
        .any(|p| strip_ascii_prefix_ci(no_www, p).is_some())
}

fn is_doi_arxiv_prefix(s: &str) -> bool {
    let after_doi = strip_ascii_prefix_ci(s, "doi:").unwrap_or(s);
    let after_host = strip_ascii_prefix_ci(after_doi, "doi.org/")
        .or_else(|| strip_ascii_prefix_ci(after_doi, "dx.doi.org/"))
        .unwrap_or(after_doi);
    strip_ascii_prefix_ci(after_host, "10.48550/arxiv.").is_some()
}

#[cfg(test)]
mod tests {
    use super::find_explicit_arxiv_id;

    #[test]
    fn accepts_explicit_prefixes() {
        let cases = [
            ("arXiv:2312.00752v1 [cs.LG] 1 Dec 2023", "2312.00752v1"),
            ("Published at (arXiv: 1706.03762).", "1706.03762"),
            ("https://arxiv.org/abs/1706.03762v7", "1706.03762v7"),
            ("arxiv.org/pdf/2312.00752.pdf", "2312.00752"),
            ("https://ar5iv.labs.arxiv.org/html/1706.03762", "1706.03762"),
            ("https://alphaxiv.org/abs/2312.00752", "2312.00752"),
            ("doi:10.48550/arXiv.2312.00752", "2312.00752"),
            ("ARXIV:hep-th/9901001,", "hep-th/9901001"),
        ];
        for (input, expected) in cases {
            let found = find_explicit_arxiv_id(input).map(|id| id.as_str().to_owned());
            assert_eq!(found.as_deref(), Some(expected), "input={input}");
        }
    }

    #[test]
    fn rejects_bare_numbers_and_unrelated_urls() {
        let cases = [
            "See Eq. 2312.00752 for details.",
            "Release v1.0 from 2024.12345",
            "1706.03762",
            "https://example.com/arxiv.org/abs/2312.00752",
            "arXiv:not-an-id",
            "",
        ];
        for input in cases {
            assert_eq!(find_explicit_arxiv_id(input), None, "input={input}");
        }
    }
}
