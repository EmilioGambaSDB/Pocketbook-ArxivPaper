//! Chapter splitting, global ID deduplication, cross-chapter link rewriting, and XHTML 5 serialization.

use std::collections::{HashMap, HashSet};

use crate::dom::{
    Dom, Node, NodeId, NodeKind, has_visible_xml_text, push_xml_text, serialize_node,
};
use crate::model::{HtmlSource, PaperMeta};

use super::allowlist::percent_decode;

/// A single serialized EPUB 3.3 XHTML 5 chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterXhtml {
    pub title: String,
    pub file_name: String,
    pub xhtml: String,
    pub has_mathml: bool,
    pub has_svg: bool,
}

pub(crate) struct DraftChapter {
    pub title: String,
    pub file_name: String,
    pub root: NodeId,
}

/// Splits top-level `<section>`, `.ltx_appendix`, and `.ltx_bibliography` elements into chapters.
pub(crate) fn split_chapters(dom: &mut Dom, article: NodeId) -> Vec<DraftChapter> {
    let front_root = dom.alloc_fragment();
    let mut chapters = vec![DraftChapter {
        title: "Title page".to_owned(),
        file_name: "front.xhtml".to_owned(),
        root: front_root,
    }];

    for child in dom.children(article) {
        if let Some(el) = dom.element(child) {
            let is_sec = el.tag == "section"
                || el.has_class("ltx_appendix")
                || el.has_class("ltx_bibliography");
            if is_sec {
                let ch_root = dom.alloc_fragment();
                let title = extract_heading_title(dom, child);
                dom.append(ch_root, child);
                chapters.push(DraftChapter {
                    title,
                    file_name: format!("ch{:02}.xhtml", chapters.len()),
                    root: ch_root,
                });
            } else if let Some(last) = chapters.last() {
                dom.append(last.root, child);
            }
        } else if let Some(Node {
            kind: NodeKind::Text(t),
            ..
        }) = dom.get(child)
            && !t.trim().is_empty()
        {
            let p = dom.el::<&str, &str>("p", []);
            dom.append(p, child);
            if let Some(last) = chapters.last() {
                dom.append(last.root, p);
            }
        }
    }
    chapters
}

fn extract_heading_title(dom: &Dom, section: NodeId) -> String {
    for id in dom.descendants(section) {
        if let Some(el) = dom.element(id)
            && matches!(el.tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        {
            let title = dom
                .text_content(id)
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if has_visible_xml_text(&title) {
                return title;
            }
        }
    }
    "Section".to_owned()
}

pub(crate) fn deduplicate_ids(dom: &mut Dom, chapters: &[DraftChapter]) {
    let mut seen = HashSet::new();
    let mut next_suffix: HashMap<String, u32> = HashMap::new();
    for ch in chapters {
        for id in dom.descendants(ch.root) {
            let Some(raw) = dom
                .element(id)
                .and_then(|e| e.attr("id"))
                .map(str::to_owned)
            else {
                continue;
            };
            if seen.insert(raw.clone()) {
                continue;
            }
            let unique = next_unique_id(&raw, &mut seen, &mut next_suffix);
            if let Some(el) = dom.element_mut(id) {
                el.set_attr("id", unique);
            }
        }
    }
}

fn next_unique_id(
    raw: &str,
    seen: &mut HashSet<String>,
    next_suffix: &mut HashMap<String, u32>,
) -> String {
    let entry = next_suffix.entry(raw.to_owned()).or_insert(2);
    loop {
        let candidate = format!("{raw}-dup{}", *entry);
        *entry += 1;
        if seen.insert(candidate.clone()) {
            return candidate;
        }
    }
}

pub(crate) fn fix_cross_chapter_links(dom: &mut Dom, chapters: &[DraftChapter]) {
    let mut id_map: HashMap<String, &str> = HashMap::new();
    for ch in chapters {
        for id in dom.descendants(ch.root) {
            if let Some(eid) = dom.element(id).and_then(|e| e.attr("id")) {
                id_map.entry(eid.to_owned()).or_insert(&ch.file_name);
            }
        }
    }

    for ch in chapters {
        rewrite_chapter_anchors(dom, ch.root, &ch.file_name, &id_map);
    }
}

fn rewrite_chapter_anchors(
    dom: &mut Dom,
    root: NodeId,
    cur_file: &str,
    id_map: &HashMap<String, &str>,
) {
    let anchors: Vec<NodeId> = dom
        .descendants(root)
        .into_iter()
        .filter(|&id| {
            dom.element(id)
                .is_some_and(|e| e.tag == "a" && e.attr("href").is_some())
        })
        .collect();

    for a_id in anchors {
        let Some(raw_frag) = dom
            .element(a_id)
            .and_then(|e| e.attr("href"))
            .and_then(|h| h.strip_prefix('#'))
            .map(str::to_owned)
        else {
            continue;
        };
        let target = id_map
            .get(&raw_frag)
            .or_else(|| id_map.get(&percent_decode(&raw_frag)));
        match target {
            None => unwrap_dangling_anchor(dom, a_id),
            Some(&target_file) if target_file != cur_file => {
                if let Some(el) = dom.element_mut(a_id) {
                    el.set_attr("href", format!("{target_file}#{raw_frag}"));
                }
            }
            Some(_) => {}
        }
    }
}

fn unwrap_dangling_anchor(dom: &mut Dom, a_id: NodeId) {
    if dom.element(a_id).and_then(|e| e.attr("id")).is_some() {
        if let Some(el) = dom.element_mut(a_id) {
            "span".clone_into(&mut el.tag);
            el.remove_attr("href");
        }
    } else {
        dom.unwrap(a_id);
    }
}

pub(crate) fn serialize_chapters(
    dom: &Dom,
    chapters: &[DraftChapter],
    meta: &PaperMeta,
    source: HtmlSource,
) -> Vec<ChapterXhtml> {
    let mut out = Vec::with_capacity(chapters.len());
    for ch in chapters {
        if dom.children_slice(ch.root).is_empty() && ch.file_name != "front.xhtml" {
            continue;
        }
        let (mut body, mut has_mathml, mut has_svg) = (String::with_capacity(8192), false, false);
        if ch.file_name == "front.xhtml" {
            write_front_header(&mut body, meta, source);
        }
        serialize_node(dom, ch.root, &mut body, &mut has_mathml, &mut has_svg);
        out.push(ChapterXhtml {
            title: ch.title.clone(),
            file_name: ch.file_name.clone(),
            xhtml: wrap_xhtml_document(&ch.title, &body),
            has_mathml,
            has_svg,
        });
    }
    out
}

fn wrap_xhtml_document(title: &str, body: &str) -> String {
    let mut x = String::with_capacity(body.len() + 384);
    x.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html>\n");
    x.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"en\" lang=\"en\">\n");
    x.push_str("<head>\n<meta charset=\"UTF-8\"/>\n<title>");
    push_xml_text(&mut x, title);
    x.push_str("</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"style/paper.css\"/>\n</head>\n<body>\n");
    x.push_str(body);
    x.push_str("\n</body>\n</html>\n");
    x
}

fn write_front_header(out: &mut String, meta: &PaperMeta, source: HtmlSource) {
    out.push_str("<p class=\"paper-source\">arXiv:");
    push_xml_text(out, meta.arxiv_id.as_str());
    if let Some(cat) = meta.primary_category.as_deref() {
        out.push_str(" [");
        push_xml_text(out, cat);
        out.push(']');
    }
    if let Some(pub_date) = meta.published.as_deref() {
        out.push_str(" · ");
        push_xml_text(out, pub_date);
    }
    out.push_str(" · converted from ");
    push_xml_text(out, source.label());
    out.push_str("</p>");
}
