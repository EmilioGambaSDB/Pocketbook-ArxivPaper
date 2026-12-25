//! XXE-proof arXiv Atom API XML parser (`roxmltree`).

use arxiv2pb_core::{ArxivId, DocumentId, PaperMeta};

use crate::policy::NetError;

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const ARXIV_NS: &str = "http://arxiv.org/schemas/atom";

/// Parses an arXiv Atom API response using XXE-proof `roxmltree`.
pub fn parse_atom_metadata(xml: &str, id: &ArxivId) -> Result<PaperMeta, NetError> {
    let opts = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50_000,
    };
    let doc = roxmltree::Document::parse_with_options(xml, opts)
        .map_err(|e| NetError::Parse(format!("Atom XML: {e}")))?;

    let entry = doc
        .root_element()
        .children()
        .find(|n| is_elem(n, ATOM_NS, "entry"))
        .ok_or_else(|| NetError::NotFound(format!("arXiv has no paper with ID {id}")))?;

    let raw_title = child_text(entry, ATOM_NS, "title")
        .ok_or_else(|| NetError::NotFound(format!("arXiv entry missing title for {id}")))?;
    let title = collapse_ws(&raw_title);
    if title.eq_ignore_ascii_case("error") {
        let summary = child_text(entry, ATOM_NS, "summary")
            .map(|s| collapse_ws(&s))
            .unwrap_or_default();
        return Err(NetError::NotFound(format!(
            "arXiv API error for {id}: {summary}"
        )));
    }

    let authors = entry
        .children()
        .filter(|n| is_elem(n, ATOM_NS, "author"))
        .filter_map(|a| child_text(a, ATOM_NS, "name"))
        .map(|s| collapse_ws(&s))
        .filter(|s| !s.is_empty())
        .collect();
    let abstract_text = child_text(entry, ATOM_NS, "summary")
        .map(|s| collapse_ws(&s))
        .unwrap_or_default();
    let published = child_text(entry, ATOM_NS, "published")
        .and_then(|s| extract_valid_ymd(s.trim()).map(str::to_owned));
    let primary_category = entry
        .children()
        .find(|n| is_elem(n, ARXIV_NS, "primary_category"))
        .and_then(|n| n.attribute("term"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(PaperMeta {
        id: DocumentId::Arxiv(id.clone()),
        title,
        authors,
        abstract_text,
        published,
        primary_category,
    })
}

fn extract_valid_ymd(s: &str) -> Option<&str> {
    let b = s.as_bytes();
    (b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit))
    .then(|| &s[..10])
}

fn is_elem(node: &roxmltree::Node<'_, '_>, ns: &str, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some(ns)
}

fn child_text(parent: roxmltree::Node<'_, '_>, ns: &str, name: &str) -> Option<String> {
    let node = parent.children().find(|n| is_elem(n, ns, name))?;
    let mut out = String::new();
    for child in node.children().filter(roxmltree::Node::is_text) {
        if let Some(t) = child.text() {
            out.push_str(t);
        }
    }
    (!out.is_empty()).then_some(out)
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
