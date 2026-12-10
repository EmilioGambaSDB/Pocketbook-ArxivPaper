//! Structural XHTML 5 transforms: equation-table flattening, inline-around-block splitting,
//! chapter splitting, EPUB 3 popup footnotes, deterministic ID deduplication, cross-chapter
//! link rewriting, and strict XHTML 5 serialization.

use std::collections::{HashMap, HashSet};

use crate::html::arena::{Arena, Attr, Node, NodeId, NodeKind, Ns, push_xml_text, serialize_node};
use crate::model::{HtmlSource, PaperMeta};

const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

const INLINE_ONLY_CONTAINERS: &[&str] = &[
    "p", "a", "h1", "h2", "h3", "h4", "h5", "h6", "span", "em", "strong", "caption", "b", "i", "u",
    "s", "small", "cite", "code", "kbd", "samp", "var", "abbr", "dfn", "q", "sub", "sup", "mark",
    "time", "bdi", "bdo", "del", "ins",
];

const FLOW_PARENTS: &[&str] = &[
    "article",
    "section",
    "aside",
    "div",
    "blockquote",
    "figure",
    "figcaption",
    "li",
    "dd",
    "td",
    "th",
];

/// A single serialized EPUB 3.3 XHTML 5 chapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterXhtml {
    pub title: String,
    pub file_name: String,
    pub xhtml: String,
    pub has_mathml: bool,
    pub has_svg: bool,
}

struct DraftChapter {
    title: String,
    file_name: String,
    nodes: Vec<NodeId>,
}

/// Runs all structural transforms on the sanitized `article` and serializes each chapter to XHTML 5.
#[must_use]
pub fn transform_and_serialize(
    arena: &mut Arena,
    article: NodeId,
    meta: &PaperMeta,
    source: HtmlSource,
) -> Vec<ChapterXhtml> {
    flatten_equation_tables(arena, article);
    fix_block_nesting(arena, article);
    cleanup_structural_validity(arena, article);

    let mut chapters = split_chapters(arena, article);
    move_footnotes(arena, &mut chapters);
    // Ensure footnote extraction did not introduce block-in-inline or nested links.
    for ch in &chapters {
        for &node in &ch.nodes {
            fix_block_nesting(arena, node);
            cleanup_structural_validity(arena, node);
        }
    }

    deduplicate_ids(arena, &chapters);
    fix_cross_chapter_links(arena, &chapters);

    serialize_chapters(arena, &chapters, meta, source)
}

/// Flattens LaTeXML equation layout tables (`table.ltx_equation`, `.ltx_equationgroup`, `.ltx_eqn_table`)
/// into centered `<div class="equation"><div class="eq-line">...</div></div>` blocks.
fn flatten_equation_tables(arena: &mut Arena, article: NodeId) {
    let tables: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|el| {
                el.tag == "table"
                    && (el.has_class("ltx_equation")
                        || el.has_class("ltx_equationgroup")
                        || el.has_class("ltx_eqn_table"))
            }) && !arena.has_ancestor(id, |anc| {
                anc.tag == "table" && anc.has_class_prefix("ltx_eqn")
            })
        })
        .collect();

    for table_id in tables {
        if arena.parent(table_id).is_none() {
            continue;
        }
        let mut block_attrs = vec![Attr {
            name: "class".to_owned(),
            value: "equation".to_owned(),
        }];
        if let Some(tid) = arena
            .element(table_id)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned)
        {
            block_attrs.push(Attr {
                name: "id".to_owned(),
                value: tid,
            });
        }
        let block = arena.new_element("div", Ns::Html, block_attrs);

        let rows: Vec<NodeId> = arena
            .descendants(table_id)
            .into_iter()
            .filter(|&id| arena.element(id).is_some_and(|e| e.tag == "tr"))
            .collect();

        for row_id in rows {
            let mut line_attrs = vec![Attr {
                name: "class".to_owned(),
                value: "eq-line".to_owned(),
            }];
            if let Some(rid) = arena
                .element(row_id)
                .and_then(|e| e.attr("id"))
                .map(str::to_owned)
            {
                line_attrs.push(Attr {
                    name: "id".to_owned(),
                    value: rid,
                });
            }
            let line = arena.new_element("div", Ns::Html, line_attrs);
            let mut eqno: Option<String> = None;

            for cell_id in arena.children(row_id) {
                let Some(cell) = arena.element(cell_id) else {
                    continue;
                };
                if !matches!(cell.tag.as_str(), "td" | "th") {
                    continue;
                }
                if cell.has_class("ltx_eqn_eqno") {
                    let txt = arena.text_content(cell_id).trim().to_owned();
                    if !txt.is_empty() {
                        eqno = Some(txt);
                    }
                    continue;
                }
                arena.reparent_children(cell_id, line);
            }

            if let Some(num_text) = eqno {
                let span = arena.new_element(
                    "span",
                    Ns::Html,
                    vec![Attr {
                        name: "class".to_owned(),
                        value: "eqno".to_owned(),
                    }],
                );
                let txt_node = arena.new_text(num_text);
                arena.append_child(span, txt_node);
                arena.append_child(line, span);
            }

            if arena.has_meaningful_content(line) {
                arena.append_child(block, line);
            }
        }

        arena.replace_with(table_id, block);
    }
}

/// Properly splits inline/phrasing containers around block descendants (or flattens blocks inside
/// `<caption>` / non-flow parents) so NO block tag ever appears as a descendant of
/// `<p>`, `<a>`, `<h1>`–`<h6>`, `<span>`, `<em>`, `<strong>`, or `<caption>`.
fn fix_block_nesting(arena: &mut Arena, root: NodeId) {
    for _pass in 0..64 {
        let mut changed = false;
        let nodes = arena.descendants(root);
        for id in nodes {
            if id == root || arena.parent(id).is_none() {
                continue;
            }
            let is_block = arena
                .element(id)
                .is_some_and(|e| e.ns == Ns::Html && BLOCK_TAGS.contains(&e.tag.as_str()));
            if !is_block {
                continue;
            }
            let Some(parent) = arena.parent(id) else {
                continue;
            };
            let parent_is_inline = arena.element(parent).is_some_and(|e| {
                e.ns == Ns::Html && INLINE_ONLY_CONTAINERS.contains(&e.tag.as_str())
            });
            if !parent_is_inline {
                continue;
            }

            if can_hoist_out_of(arena, parent, root) {
                split_inline_around_block(arena, parent, id);
            } else {
                demote_block_to_inline(arena, id);
            }
            changed = true;
            break;
        }
        if !changed {
            break;
        }
    }
}

/// Returns true if `inline_parent` can safely be split into siblings inside its own parent
/// (reaching a flow container without crossing `<caption>`, `<table>`, `<tr>`, `<ul>`, `<ol>`, `<dl>`).
fn can_hoist_out_of(arena: &Arena, inline_parent: NodeId, root: NodeId) -> bool {
    if inline_parent == root {
        return false;
    }
    if arena
        .element(inline_parent)
        .is_some_and(|e| e.tag == "caption")
    {
        return false;
    }
    let mut cur = arena.parent(inline_parent);
    while let Some(anc) = cur {
        let Some(el) = arena.element(anc) else {
            return false;
        };
        if el.tag == "caption" {
            return false;
        }
        if FLOW_PARENTS.contains(&el.tag.as_str()) {
            return true;
        }
        if INLINE_ONLY_CONTAINERS.contains(&el.tag.as_str()) {
            if anc == root {
                return false;
            }
            cur = arena.parent(anc);
            continue;
        }
        return false;
    }
    false
}

/// Splits `parent` around block child `block`:
/// `<P id=x> before <B/> after </P>` -> `<P id=x>before</P><B/><P>after</P>`
/// discarding empty halves (transferring `id` to `block` if `before` is empty).
fn split_inline_around_block(arena: &mut Arena, parent: NodeId, block: NodeId) {
    let mut after_nodes = Vec::new();
    let mut cur = arena.next_sibling(block);
    while let Some(sib) = cur {
        let next = arena.next_sibling(sib);
        after_nodes.push(sib);
        cur = next;
    }

    let has_after_content = after_nodes.iter().any(|&n| match arena.get(n) {
        Some(Node {
            kind: NodeKind::Element(_),
            ..
        }) => true,
        Some(Node {
            kind: NodeKind::Text(t),
            ..
        }) => !t.trim().is_empty(),
        _ => false,
    });

    if has_after_content && let Some(p_el) = arena.element(parent) {
        let clone_tag = p_el.tag.clone();
        let clone_attrs: Vec<Attr> = p_el
            .attrs
            .iter()
            .filter(|a| a.name != "id")
            .cloned()
            .collect();
        let after_clone = arena.new_element(clone_tag, Ns::Html, clone_attrs);
        for n in after_nodes {
            arena.append_child(after_clone, n);
        }
        arena.insert_after(parent, after_clone);
    } else {
        for n in after_nodes {
            arena.remove_from_parent(n);
        }
    }

    // Hoist `block` immediately after `parent` (before `after_clone` if present).
    arena.insert_after(parent, block);

    // If `parent` is now empty, remove it (preserving its `id` on `block` if `block` has none).
    if !arena.has_meaningful_content(parent) {
        if let Some(pid) = arena
            .element(parent)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned)
            && let Some(b_el) = arena.element_mut(block)
            && b_el.attr("id").is_none()
        {
            b_el.set_attr("id", pid);
        }
        arena.remove_from_parent(parent);
    }
}

/// Converts a block element inside a non-splittable container (like `<caption>`) into an inline `<span>`.
fn demote_block_to_inline(arena: &mut Arena, block: NodeId) {
    let tag = arena
        .element(block)
        .map(|e| e.tag.clone())
        .unwrap_or_default();
    if tag == "hr" {
        let space = arena.new_text(" ");
        arena.replace_with(block, space);
        return;
    }
    if let Some(el) = arena.element_mut(block) {
        "span".clone_into(&mut el.tag);
        el.attrs
            .retain(|a| matches!(a.name.as_str(), "id" | "class" | "lang" | "dir" | "title"));
    }
}

/// Enforces remaining XHTML 5 / `epubcheck` structural rules:
/// - No nested `<a>` inside `<a>`.
/// - `<figcaption>` only as direct child of `<figure>` (and at most one per `<figure>`).
/// - Stray `<li>` outside `<ul>`/`<ol>` becomes `<div>`; stray `<td>`/`<th>`/`<tr>` outside tables becomes `<span>`/`<div>`.
fn cleanup_structural_validity(arena: &mut Arena, root: NodeId) {
    let nodes = arena.descendants(root);
    for id in nodes {
        if id == root || arena.parent(id).is_none() {
            continue;
        }
        let Some(el) = arena.element(id) else {
            continue;
        };
        if el.ns != Ns::Html {
            continue;
        }
        let tag = el.tag.as_str();
        if tag == "a" && arena.has_ancestor(id, |a| a.tag == "a") {
            arena.unwrap_node(id);
            continue;
        }
        if tag == "figcaption" {
            let parent_is_figure = arena
                .parent(id)
                .and_then(|p| arena.element(p))
                .is_some_and(|e| e.tag == "figure");
            if !parent_is_figure {
                demote_to_div(arena, id, "figcaption");
            }
            continue;
        }
        if tag == "figure" {
            normalize_figure_captions(arena, id);
            continue;
        }
        if tag == "li" {
            let parent_is_list = arena
                .parent(id)
                .and_then(|p| arena.element(p))
                .is_some_and(|e| matches!(e.tag.as_str(), "ul" | "ol"));
            if !parent_is_list {
                demote_to_div(arena, id, "li-fallback");
            }
            continue;
        }
        if matches!(tag, "ul" | "ol") {
            normalize_list_children(arena, id);
            continue;
        }
        if tag == "table" {
            normalize_table_children(arena, id);
            continue;
        }
        if tag == "tr" {
            let valid_parent = arena
                .parent(id)
                .and_then(|p| arena.element(p))
                .is_some_and(|e| matches!(e.tag.as_str(), "table" | "thead" | "tbody" | "tfoot"));
            if !valid_parent {
                demote_to_div(arena, id, "tr-fallback");
            }
            continue;
        }
        if matches!(tag, "td" | "th") {
            let valid_parent = arena
                .parent(id)
                .and_then(|p| arena.element(p))
                .is_some_and(|e| e.tag == "tr");
            if !valid_parent {
                demote_to_div(arena, id, "td-fallback");
            }
        }
    }
}

fn demote_to_div(arena: &mut Arena, id: NodeId, fallback_class: &str) {
    if let Some(el) = arena.element_mut(id) {
        "div".clone_into(&mut el.tag);
        el.attrs
            .retain(|a| matches!(a.name.as_str(), "id" | "class" | "lang" | "dir" | "title"));
        if el.attr("class").is_none() {
            el.set_attr("class", fallback_class);
        }
    }
}

fn normalize_figure_captions(arena: &mut Arena, figure_id: NodeId) {
    let caps: Vec<NodeId> = arena
        .children(figure_id)
        .into_iter()
        .filter(|&c| arena.element(c).is_some_and(|e| e.tag == "figcaption"))
        .collect();
    if caps.is_empty() {
        return;
    }
    // Keep the first figcaption moved to the end (or first), convert any extra figcaptions to <div>.
    let kept = caps[0];
    for &extra in &caps[1..] {
        demote_to_div(arena, extra, "figcaption");
    }
    // Ensure kept figcaption is either first or last child of figure (move to last).
    arena.append_child(figure_id, kept);
}

fn normalize_list_children(arena: &mut Arena, list_id: NodeId) {
    for child in arena.children(list_id) {
        match arena.get(child).map(|n| &n.kind) {
            Some(NodeKind::Element(e)) if e.tag == "li" => {}
            Some(NodeKind::Text(t)) if t.trim().is_empty() => {}
            Some(NodeKind::Comment) => arena.remove_from_parent(child),
            _ => {
                let li = arena.new_element("li", Ns::Html, Vec::new());
                arena.insert_before(child, li);
                arena.append_child(li, child);
            }
        }
    }
}

fn normalize_table_children(arena: &mut Arena, table_id: NodeId) {
    let mut first_caption = None;
    for child in arena.children(table_id) {
        let Some(el) = arena.element(child) else {
            continue;
        };
        if el.tag == "caption" {
            if first_caption.is_none() {
                first_caption = Some(child);
            } else {
                // Only one <caption> is legal in XHTML 5; drop duplicates into a row or unwrap.
                arena.unwrap_node(child);
            }
        }
    }
    if let Some(cap) = first_caption
        && let Some(first) = arena.first_child(table_id)
        && first != cap
    {
        arena.insert_before(first, cap);
    }
}

/// Splits top-level `<section>`, `.ltx_appendix`, and `.ltx_bibliography` elements into chapters.
fn split_chapters(arena: &mut Arena, article: NodeId) -> Vec<DraftChapter> {
    let mut chapters = vec![DraftChapter {
        title: "Title page".to_owned(),
        file_name: "front.xhtml".to_owned(),
        nodes: Vec::new(),
    }];

    for child in arena.children(article) {
        if let Some(el) = arena.element(child) {
            let is_section = el.tag == "section"
                || el.has_class("ltx_appendix")
                || el.has_class("ltx_bibliography");
            if is_section {
                let title = extract_heading_title(arena, child);
                let file_name = format!("ch{:02}.xhtml", chapters.len());
                chapters.push(DraftChapter {
                    title,
                    file_name,
                    nodes: vec![child],
                });
            } else if let Some(last) = chapters.last_mut() {
                last.nodes.push(child);
            }
        } else if let Some(Node {
            kind: NodeKind::Text(t),
            ..
        }) = arena.get(child)
            && !t.trim().is_empty()
        {
            let p = arena.new_element("p", Ns::Html, Vec::new());
            arena.append_child(p, child);
            if let Some(last) = chapters.last_mut() {
                last.nodes.push(p);
            }
        }
    }

    chapters
}

fn extract_heading_title(arena: &Arena, section: NodeId) -> String {
    for id in arena.descendants(section) {
        if let Some(el) = arena.element(id)
            && matches!(el.tag.as_str(), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        {
            let text = arena.text_content(id);
            let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
            if !collapsed.is_empty() {
                return collapsed;
            }
        }
    }
    "Section".to_owned()
}

/// Converts LaTeXML hover-footnotes into EPUB 3 popup `<aside epub:type="footnote">` collected at
/// the end of each chapter.
fn move_footnotes(arena: &mut Arena, chapters: &mut [DraftChapter]) {
    let mut counter = 0usize;

    for ch in chapters {
        let mut notes: Vec<NodeId> = Vec::new();
        for &root in &ch.nodes {
            replace_standalone_footnote_marks(arena, root);
            extract_full_footnotes(arena, root, &mut counter, &mut notes);
        }
        if !notes.is_empty() {
            ch.nodes.push(build_footnotes_section(arena, &notes));
        }
    }
}

fn replace_standalone_footnote_marks(arena: &mut Arena, root: NodeId) {
    let mark_only_nodes: Vec<NodeId> = arena
        .descendants(root)
        .into_iter()
        .filter(|&id| {
            arena
                .element(id)
                .is_some_and(|e| e.has_class("ltx_note") && e.has_class("ltx_role_footnotemark"))
        })
        .collect();
    for m_id in mark_only_nodes {
        if arena.parent(m_id).is_none() {
            continue;
        }
        let mark_txt = find_descendant_by_class(arena, m_id, "ltx_note_mark")
            .map(|id| arena.text_content(id).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "*".to_owned());
        let sup = arena.new_element("sup", Ns::Html, Vec::new());
        let t = arena.new_text(mark_txt);
        arena.append_child(sup, t);
        arena.replace_with(m_id, sup);
    }
}

fn extract_full_footnotes(
    arena: &mut Arena,
    root: NodeId,
    counter: &mut usize,
    notes: &mut Vec<NodeId>,
) {
    let note_nodes: Vec<NodeId> = arena
        .descendants(root)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|e| {
                e.has_class("ltx_note")
                    && (e.has_class("ltx_role_footnote") || e.has_class("ltx_role_thanks"))
            })
        })
        .collect();
    for note_id in note_nodes {
        if arena.parent(note_id).is_none() {
            continue;
        }
        let Some(content_id) = find_descendant_by_class(arena, note_id, "ltx_note_content") else {
            continue;
        };
        *counter += 1;
        let label = find_descendant_by_class(arena, note_id, "ltx_note_mark")
            .map(|id| arena.text_content(id).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| counter.to_string());

        let inner_noise: Vec<NodeId> = arena
            .descendants(content_id)
            .into_iter()
            .filter(|&d| {
                d != content_id
                    && arena.element(d).is_some_and(|e| {
                        e.has_class("ltx_note_mark")
                            || e.has_class("ltx_tag_note")
                            || e.has_class("ltx_note_type")
                    })
            })
            .collect();
        for n in inner_noise {
            arena.remove_from_parent(n);
        }

        let nid = format!("fn{counter}");
        let ref_id = format!("{nid}-ref");
        let a_ref = build_noteref(arena, &nid, &ref_id, &label);
        let aside = build_footnote_aside(arena, &nid, &ref_id, &label, content_id);
        notes.push(aside);
        arena.replace_with(note_id, a_ref);
    }
}

fn build_noteref(arena: &mut Arena, nid: &str, ref_id: &str, label: &str) -> NodeId {
    let a_ref = arena.new_element(
        "a",
        Ns::Html,
        vec![
            Attr {
                name: "href".to_owned(),
                value: format!("#{nid}"),
            },
            Attr {
                name: "id".to_owned(),
                value: ref_id.to_owned(),
            },
            Attr {
                name: "class".to_owned(),
                value: "noteref".to_owned(),
            },
            Attr {
                name: "epub:type".to_owned(),
                value: "noteref".to_owned(),
            },
        ],
    );
    let sup = arena.new_element("sup", Ns::Html, Vec::new());
    let sup_txt = arena.new_text(label);
    arena.append_child(sup, sup_txt);
    arena.append_child(a_ref, sup);
    a_ref
}

fn build_footnote_aside(
    arena: &mut Arena,
    nid: &str,
    ref_id: &str,
    label: &str,
    content_id: NodeId,
) -> NodeId {
    let aside = arena.new_element(
        "aside",
        Ns::Html,
        vec![
            Attr {
                name: "id".to_owned(),
                value: nid.to_owned(),
            },
            Attr {
                name: "class".to_owned(),
                value: "footnote".to_owned(),
            },
            Attr {
                name: "epub:type".to_owned(),
                value: "footnote".to_owned(),
            },
        ],
    );
    let p = arena.new_element("p", Ns::Html, Vec::new());
    let back = arena.new_element(
        "a",
        Ns::Html,
        vec![Attr {
            name: "href".to_owned(),
            value: format!("#{ref_id}"),
        }],
    );
    let back_txt = arena.new_text(label);
    arena.append_child(back, back_txt);
    arena.append_child(p, back);
    let sp = arena.new_text(" ");
    arena.append_child(p, sp);
    arena.reparent_children(content_id, p);
    arena.append_child(aside, p);
    aside
}

fn build_footnotes_section(arena: &mut Arena, notes: &[NodeId]) -> NodeId {
    let section = arena.new_element(
        "section",
        Ns::Html,
        vec![
            Attr {
                name: "class".to_owned(),
                value: "footnotes".to_owned(),
            },
            Attr {
                name: "epub:type".to_owned(),
                value: "footnotes".to_owned(),
            },
        ],
    );
    let hr = arena.new_element("hr", Ns::Html, Vec::new());
    arena.append_child(section, hr);
    for &aside in notes {
        arena.append_child(section, aside);
    }
    section
}

fn find_descendant_by_class(arena: &Arena, root: NodeId, cls: &str) -> Option<NodeId> {
    arena
        .descendants(root)
        .into_iter()
        .skip(1)
        .find(|&id| arena.element(id).is_some_and(|e| e.has_class(cls)))
}

/// Guarantees globally unique, non-empty, whitespace-free `id` attributes across all chapters.
fn deduplicate_ids(arena: &mut Arena, chapters: &[DraftChapter]) {
    let mut seen: HashSet<String> = HashSet::new();
    for ch in chapters {
        for &root in &ch.nodes {
            for id in arena.descendants(root) {
                let raw_id = arena
                    .element(id)
                    .and_then(|e| e.attr("id"))
                    .map(str::to_owned);
                let Some(raw_id) = raw_id else {
                    continue;
                };
                if seen.insert(raw_id.clone()) {
                    continue;
                }
                let mut suffix = 2u32;
                let mut candidate = format!("{raw_id}-dup{suffix}");
                while !seen.insert(candidate.clone()) {
                    suffix += 1;
                    candidate = format!("{raw_id}-dup{suffix}");
                }
                if let Some(el) = arena.element_mut(id) {
                    el.set_attr("id", candidate);
                }
            }
        }
    }
}

/// Rewrites internal `#frag` links across chapter boundaries and unwraps dangling local anchors.
fn fix_cross_chapter_links(arena: &mut Arena, chapters: &[DraftChapter]) {
    let mut id_to_chapter: HashMap<String, &str> = HashMap::new();
    for ch in chapters {
        for &root in &ch.nodes {
            for id in arena.descendants(root) {
                if let Some(elem_id) = arena.element(id).and_then(|e| e.attr("id")) {
                    id_to_chapter
                        .entry(elem_id.to_owned())
                        .or_insert(ch.file_name.as_str());
                }
            }
        }
    }

    for ch in chapters {
        for &root in &ch.nodes {
            let anchors: Vec<NodeId> = arena
                .descendants(root)
                .into_iter()
                .filter(|&id| {
                    arena
                        .element(id)
                        .is_some_and(|e| e.tag == "a" && e.attr("href").is_some())
                })
                .collect();

            for a_id in anchors {
                let Some(href) = arena
                    .element(a_id)
                    .and_then(|e| e.attr("href"))
                    .map(str::to_owned)
                else {
                    continue;
                };
                let Some(frag) = href.strip_prefix('#') else {
                    continue;
                };
                match id_to_chapter.get(frag) {
                    None => {
                        let has_id = arena.element(a_id).and_then(|e| e.attr("id")).is_some();
                        if has_id {
                            if let Some(el) = arena.element_mut(a_id) {
                                "span".clone_into(&mut el.tag);
                                el.remove_attr("href");
                            }
                        } else {
                            arena.unwrap_node(a_id);
                        }
                    }
                    Some(&target_file) if target_file != ch.file_name => {
                        if let Some(el) = arena.element_mut(a_id) {
                            el.set_attr("href", format!("{target_file}#{frag}"));
                        }
                    }
                    Some(_) => {}
                }
            }
        }
    }
}

fn serialize_chapters(
    arena: &Arena,
    chapters: &[DraftChapter],
    meta: &PaperMeta,
    source: HtmlSource,
) -> Vec<ChapterXhtml> {
    let mut out = Vec::with_capacity(chapters.len());
    for ch in chapters {
        if ch.nodes.is_empty() && ch.file_name != "front.xhtml" {
            continue;
        }
        let mut body = String::with_capacity(8192);
        let mut has_mathml = false;
        let mut has_svg = false;

        if ch.file_name == "front.xhtml" {
            write_front_header(&mut body, meta, source);
        }
        for &node in &ch.nodes {
            serialize_node(arena, node, &mut body, &mut has_mathml, &mut has_svg);
        }

        let mut xhtml = String::with_capacity(body.len() + 384);
        xhtml.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        xhtml.push_str("<!DOCTYPE html>\n");
        xhtml.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"en\" lang=\"en\">\n");
        xhtml.push_str("<head>\n<meta charset=\"UTF-8\"/>\n<title>");
        push_xml_text(&mut xhtml, &ch.title);
        xhtml.push_str("</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"style/paper.css\"/>\n</head>\n<body>\n");
        xhtml.push_str(&body);
        xhtml.push_str("\n</body>\n</html>\n");

        out.push(ChapterXhtml {
            title: ch.title.clone(),
            file_name: ch.file_name.clone(),
            xhtml,
            has_mathml,
            has_svg,
        });
    }
    out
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
