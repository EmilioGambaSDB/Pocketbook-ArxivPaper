//! XXE-proof arXiv Atom API XML parser (`roxmltree`).

use arxiv2pb_core::{ArxivId, PaperMeta};

use crate::policy::NetError;

const ATOM_NS: &str = "http://www.w3.org/2005/Atom";
const ARXIV_NS: &str = "http://arxiv.org/schemas/atom";

/// Parses an arXiv Atom API response using XXE-proof `roxmltree`.
pub fn parse_atom_metadata(xml: &str, id: &ArxivId) -> Result<PaperMeta, NetError> {
    let doc =
        roxmltree::Document::parse(xml).map_err(|e| NetError::Parse(format!("Atom XML: {e}")))?;

    let entry = doc
        .descendants()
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
        .map(|s| s.trim().chars().take(10).collect::<String>())
        .filter(|s| s.len() == 10);
    let primary_category = entry
        .children()
        .find(|n| is_elem(n, ARXIV_NS, "primary_category"))
        .and_then(|n| n.attribute("term"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);

    Ok(PaperMeta {
        arxiv_id: id.clone(),
        title,
        authors,
        abstract_text,
        published,
        primary_category,
    })
}

fn is_elem(node: &roxmltree::Node<'_, '_>, ns: &str, name: &str) -> bool {
    node.is_element() && node.tag_name().name() == name && node.tag_name().namespace() == Some(ns)
}

fn child_text(parent: roxmltree::Node<'_, '_>, ns: &str, name: &str) -> Option<String> {
    parent
        .children()
        .find(|n| is_elem(n, ns, name))
        .and_then(|n| n.text())
        .map(str::to_owned)
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}
