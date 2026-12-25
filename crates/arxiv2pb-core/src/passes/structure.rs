//! XHTML 5 parent-child structural legality pass (tables, lists, figures, links, `<bdo>`).

use crate::dom::{Dom, NodeId, NodeKind, Ns};

use super::allowlist::{INLINE_CONTAINERS, has_word};

/// Enforces XHTML 5 parent-child legality (`<a>`, `<bdo>`, `<figure>`, `<ul>`/`<ol>`, `<table>`, `<dl>`).
pub fn cleanup_structural_validity(dom: &mut Dom, root: NodeId) {
    let mut stack = vec![(root, false)];
    while let Some((id, in_a)) = stack.pop() {
        if id != root && dom.parent(id).is_none() {
            continue;
        }
        let info = dom.element(id).filter(|e| e.ns == Ns::Html).map(|e| {
            (
                e.tag.clone(),
                e.attr("dir").is_some_and(|d| matches!(d, "ltr" | "rtl")),
            )
        });
        let Some((tag, has_bdo_dir)) = info else {
            stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, in_a)));
            continue;
        };
        if id != root && fix_node_structure(dom, id, &tag, has_bdo_dir, in_a) {
            stack.push((id, in_a));
            continue;
        }
        let next_in_a = in_a || tag == "a";
        stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, next_in_a)));
    }
}

fn fix_node_structure(dom: &mut Dom, id: NodeId, tag: &str, has_bdo_dir: bool, in_a: bool) -> bool {
    let p_tag = dom
        .parent(id)
        .and_then(|p| dom.element(p))
        .map(|e| e.tag.clone());
    let p_ref = p_tag.as_deref();
    let in_inline = p_ref.is_some_and(|t| has_word(INLINE_CONTAINERS, t));
    match tag {
        "a" if in_a => {
            dom.unwrap(id);
            false
        }
        "bdo" if !has_bdo_dir => {
            dom.unwrap(id);
            false
        }
        "figcaption" if p_ref != Some("figure") => demote_safe(dom, id, "figcaption", in_inline),
        "figure" => {
            normalize_figure_captions(dom, id);
            false
        }
        "li" if !matches!(p_ref, Some("ul" | "ol")) => {
            demote_safe(dom, id, "li-fallback", in_inline)
        }
        "dt" | "dd" if p_ref != Some("dl") => demote_safe(dom, id, "dl-fallback", in_inline),
        "ul" | "ol" => {
            normalize_list_children(dom, id);
            false
        }
        "table" => {
            normalize_table_children(dom, id);
            false
        }
        "colgroup" => fix_colgroup(dom, id, p_ref, in_inline),
        "col" if !matches!(p_ref, Some("colgroup" | "table")) => {
            dom.remove(id);
            false
        }
        "thead" | "tbody" | "tfoot" | "caption" if p_ref != Some("table") => {
            demote_safe(dom, id, "table-fallback", in_inline)
        }
        "tr" if !matches!(p_ref, Some("table" | "thead" | "tbody" | "tfoot")) => {
            demote_safe(dom, id, "tr-fallback", in_inline)
        }
        "td" | "th" if p_ref != Some("tr") => demote_safe(dom, id, "td-fallback", in_inline),
        _ => false,
    }
}

fn fix_colgroup(dom: &mut Dom, id: NodeId, p_ref: Option<&str>, in_inline: bool) -> bool {
    let has_col = dom
        .children_slice(id)
        .iter()
        .any(|&c| dom.element(c).is_some_and(|e| e.tag == "col"));
    if has_col && let Some(el) = dom.element_mut(id) {
        el.remove_attr("span");
    }
    if p_ref != Some("table") {
        return demote_safe(dom, id, "colgroup-fallback", in_inline);
    }
    false
}

fn demote_safe(dom: &mut Dom, id: NodeId, fallback_class: &str, inline: bool) -> bool {
    if let Some(el) = dom.element_mut(id) {
        (if inline { "span" } else { "div" }).clone_into(&mut el.tag);
        el.attrs
            .retain(|(k, _)| matches!(k.as_str(), "id" | "class" | "lang" | "dir" | "title"));
        if el.attr("class").is_none() {
            el.set_attr("class", fallback_class);
        }
    }
    false
}

fn normalize_figure_captions(dom: &mut Dom, figure_id: NodeId) {
    let caps: Vec<NodeId> = dom
        .children_slice(figure_id)
        .iter()
        .copied()
        .filter(|&c| dom.element(c).is_some_and(|e| e.tag == "figcaption"))
        .collect();
    if let Some((&kept, extras)) = caps.split_first() {
        for &extra in extras {
            demote_safe(dom, extra, "figcaption", false);
        }
        dom.append(figure_id, kept);
    }
}

fn normalize_list_children(dom: &mut Dom, list_id: NodeId) {
    for child in dom.children(list_id) {
        match dom.get(child).map(|n| &n.kind) {
            Some(NodeKind::Element(e)) if e.tag == "li" => {}
            Some(NodeKind::Text(t)) if t.trim().is_empty() => {}
            Some(NodeKind::Comment) => dom.remove(child),
            _ => {
                let li = dom.el::<&str, &str>("li", []);
                dom.insert_before(child, li);
                dom.append(li, child);
            }
        }
    }
}

fn normalize_table_children(dom: &mut Dom, table_id: NodeId) {
    let mut first_cap = None;
    for child in dom.children(table_id) {
        let Some(tag) = dom.element(child).map(|e| e.tag.as_str()) else {
            continue;
        };
        if tag == "caption" {
            if first_cap.is_none() {
                first_cap = Some(child);
            } else {
                demote_safe(dom, child, "table-caption-extra", false);
                dom.insert_after(table_id, child);
            }
        } else if !matches!(tag, "colgroup" | "thead" | "tbody" | "tfoot" | "tr") {
            dom.insert_after(table_id, child);
        }
    }
    if let Some(cap) = first_cap
        && let Some(&first) = dom.children_slice(table_id).first()
        && first != cap
    {
        dom.insert_before(first, cap);
    }
}
