//! Best-effort HTML metadata extractor for local HTML documents and LaTeXML fallbacks.

use std::collections::HashSet;

use crate::dom::{Dom, NodeId, NodeKind, Ns, check_html_depth, parse_html};
use crate::model::Limits;

const MAX_TITLE_CHARS: usize = 512;
const MAX_AUTHOR_CHARS: usize = 200;
const MAX_AUTHORS: usize = 100;
const MAX_ABSTRACT_CHARS: usize = 8_000;
const MAX_DATE_CHARS: usize = 64;

/// Bounded metadata scraped from HTML `<head>` tags and LaTeXML body fallbacks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ExtractedMeta {
    pub title: Option<String>,
    pub authors: Vec<String>,
    pub abstract_text: Option<String>,
    pub published: Option<String>,
}

#[derive(Default)]
struct HeadMeta {
    citation_title: Option<String>,
    og_title: Option<String>,
    html_title: Option<String>,
    authors: Vec<String>,
    seen_authors: HashSet<String>,
    citation_date: Option<String>,
    dc_date: Option<String>,
    article_date: Option<String>,
    description: Option<String>,
    og_description: Option<String>,
}

impl HeadMeta {
    fn push_author(&mut self, raw: &str) {
        push_unique_author(&mut self.authors, &mut self.seen_authors, raw);
    }

    fn apply_meta_tag(&mut self, key: &str, content: &str) {
        match key {
            "citation_title" => set_if_empty(&mut self.citation_title, content, MAX_TITLE_CHARS),
            "og:title" => set_if_empty(&mut self.og_title, content, MAX_TITLE_CHARS),
            "citation_author" | "author" | "dc.creator" => self.push_author(content),
            "citation_publication_date" => {
                set_if_empty(&mut self.citation_date, content, MAX_DATE_CHARS);
            }
            "dc.date" => set_if_empty(&mut self.dc_date, content, MAX_DATE_CHARS),
            "article:published_time" => {
                set_if_empty(&mut self.article_date, content, MAX_DATE_CHARS);
            }
            "description" => set_if_empty(&mut self.description, content, MAX_ABSTRACT_CHARS),
            "og:description" => set_if_empty(&mut self.og_description, content, MAX_ABSTRACT_CHARS),
            _ => {}
        }
    }
}

/// Extracts bounded document metadata from untrusted HTML bytes.
///
/// Respects [`Limits::MAX_HTML_BYTES`] and [`Limits::MAX_HTML_DEPTH`], returning an empty
/// [`ExtractedMeta`] if the input exceeds those budgets.
#[must_use]
pub fn extract_html_meta(html_bytes: &[u8]) -> ExtractedMeta {
    if html_bytes.len() > Limits::MAX_HTML_BYTES
        || check_html_depth(html_bytes, Limits::MAX_HTML_DEPTH).is_err()
    {
        return ExtractedMeta::default();
    }
    let dom = parse_html(html_bytes);
    let mut head = HeadMeta::default();
    collect_head_meta(&dom, &mut head);

    let (ltx_title, ltx_authors, ltx_abstract) = collect_latexml_fallbacks(&dom);
    let title = head
        .citation_title
        .or(head.og_title)
        .or(ltx_title)
        .or(head.html_title);
    let authors = if head.authors.is_empty() {
        ltx_authors
    } else {
        head.authors
    };
    let abstract_text = head.description.or(head.og_description).or(ltx_abstract);
    let published = head.citation_date.or(head.dc_date).or(head.article_date);

    ExtractedMeta {
        title,
        authors,
        abstract_text,
        published,
    }
}

fn collect_head_meta(dom: &Dom, head: &mut HeadMeta) {
    let mut stack = vec![(dom.document(), false)];
    while let Some((id, in_head)) = stack.pop() {
        let Some(el) = dom.element(id) else {
            stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, in_head)));
            continue;
        };
        if el.ns == Ns::Html && el.tag == "body" {
            continue;
        }
        let now_head = in_head || (el.ns == Ns::Html && el.tag == "head");
        if now_head && el.ns == Ns::Html {
            match el.tag.as_str() {
                "title" => {
                    let raw = dom.text_content(id);
                    set_if_empty(&mut head.html_title, &raw, MAX_TITLE_CHARS);
                    continue;
                }
                "meta" => {
                    if let Some(content) = el.attr("content") {
                        for attr in ["name", "property"] {
                            if let Some(key) = el.attr(attr) {
                                head.apply_meta_tag(&key.trim().to_ascii_lowercase(), content);
                            }
                        }
                    }
                    continue;
                }
                _ => {}
            }
        }
        stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, now_head)));
    }
}

fn collect_latexml_fallbacks(dom: &Dom) -> (Option<String>, Vec<String>, Option<String>) {
    let mut title = None;
    let mut authors = Vec::new();
    let mut seen_authors = HashSet::new();
    let mut abstract_text = None;

    for id in dom.descendants(dom.document()) {
        let Some(el) = dom.element(id) else {
            continue;
        };
        if el.ns != Ns::Html {
            continue;
        }
        if title.is_none() && el.has_class("ltx_title_document") {
            let raw = dom.text_content(id);
            set_if_empty(&mut title, &raw, MAX_TITLE_CHARS);
        } else if el.has_class("ltx_personname") {
            let raw = dom.text_content(id);
            push_unique_author(&mut authors, &mut seen_authors, &raw);
        } else if abstract_text.is_none() && el.has_class("ltx_abstract") {
            let raw = collect_abstract_text(dom, id);
            set_if_empty(&mut abstract_text, &raw, MAX_ABSTRACT_CHARS);
        }
    }
    (title, authors, abstract_text)
}

fn collect_abstract_text(dom: &Dom, root: NodeId) -> String {
    let mut out = String::new();
    let mut stack = dom
        .children_slice(root)
        .iter()
        .rev()
        .copied()
        .collect::<Vec<_>>();
    while let Some(id) = stack.pop() {
        let Some(node) = dom.get(id) else {
            continue;
        };
        match &node.kind {
            NodeKind::Element(el) if el.has_class("ltx_title_abstract") => {}
            NodeKind::Text(t) => {
                out.push_str(t);
                out.push(' ');
            }
            _ => stack.extend(node.children.iter().rev().copied()),
        }
    }
    out
}

fn push_unique_author(authors: &mut Vec<String>, seen: &mut HashSet<String>, raw: &str) {
    if authors.len() >= MAX_AUTHORS {
        return;
    }
    let Some(clean) = clean_bounded(raw, MAX_AUTHOR_CHARS) else {
        return;
    };
    if seen.insert(clean.to_lowercase()) {
        authors.push(clean);
    }
}

fn set_if_empty(slot: &mut Option<String>, raw: &str, max_chars: usize) {
    if slot.is_none() {
        *slot = clean_bounded(raw, max_chars);
    }
}

fn clean_bounded(raw: &str, max_chars: usize) -> Option<String> {
    let mut out = String::new();
    let mut count = 0usize;
    for word in raw.split_whitespace() {
        if count >= max_chars {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
            count += 1;
        }
        for ch in word.chars() {
            if count >= max_chars {
                break;
            }
            out.push(ch);
            count += 1;
        }
    }
    let trimmed = out.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}
