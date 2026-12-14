//! Strict XHTML 5 structural repair passes: block-in-inline splitting and parent-child legality.

use crate::dom::{Dom, Node, NodeId, NodeKind, Ns};

use super::allowlist::{BLOCK_TAGS, FLOW_PARENTS, INLINE_CONTAINERS, has_word};

/// Splits inline/phrasing containers around block descendants (or demotes blocks inside `<caption>`)
/// so no block element ever nests inside `<p>`, `<a>`, `<h1>`–`<h6>`, `<span>`, `<em>`, `<strong>`, etc.
pub fn fix_block_nesting(dom: &mut Dom, root: NodeId) {
    for _ in 0..64 {
        let Some((parent, block)) = find_illegal_block_in_inline(dom, root) else {
            break;
        };
        if can_hoist_out_of(dom, parent, root) {
            split_inline_around_block(dom, parent, block);
        } else {
            demote_block_to_inline(dom, block);
        }
    }
}

fn find_illegal_block_in_inline(dom: &Dom, root: NodeId) -> Option<(NodeId, NodeId)> {
    for id in dom.descendants(root) {
        if id == root {
            continue;
        }
        let is_block = dom
            .element(id)
            .is_some_and(|e| e.ns == Ns::Html && has_word(BLOCK_TAGS, &e.tag));
        if !is_block {
            continue;
        }
        let parent = dom.parent(id)?;
        let parent_inline = dom
            .element(parent)
            .is_some_and(|e| e.ns == Ns::Html && has_word(INLINE_CONTAINERS, &e.tag));
        if parent_inline {
            return Some((parent, id));
        }
    }
    None
}

fn can_hoist_out_of(dom: &Dom, inline_parent: NodeId, root: NodeId) -> bool {
    if inline_parent == root
        || dom
            .element(inline_parent)
            .is_some_and(|e| e.tag == "caption")
    {
        return false;
    }
    let mut cur = dom.parent(inline_parent);
    while let Some(anc) = cur {
        let Some(el) = dom.element(anc) else {
            return false;
        };
        if el.tag == "caption" {
            return false;
        }
        if has_word(FLOW_PARENTS, &el.tag) {
            return true;
        }
        if has_word(INLINE_CONTAINERS, &el.tag) && anc != root {
            cur = dom.parent(anc);
            continue;
        }
        return false;
    }
    false
}

fn split_inline_around_block(dom: &mut Dom, parent: NodeId, block: NodeId) {
    let after = dom.siblings_after(block);
    let has_after = after.iter().any(|&n| match dom.get(n) {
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

    if has_after && let Some(p_el) = dom.element(parent) {
        let tag = p_el.tag.clone();
        let attrs: Vec<_> = p_el
            .attrs
            .iter()
            .filter(|(k, _)| k != "id")
            .cloned()
            .collect();
        let after_el = dom.el(tag, attrs);
        for n in after {
            dom.append(after_el, n);
        }
        dom.insert_after(parent, after_el);
    } else {
        for n in after {
            dom.remove(n);
        }
    }

    dom.insert_after(parent, block);

    if !dom.has_meaningful_content(parent) {
        if let Some(pid) = dom
            .element(parent)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned)
            && let Some(b_el) = dom.element_mut(block)
            && b_el.attr("id").is_none()
        {
            b_el.set_attr("id", pid);
        }
        dom.remove(parent);
    }
}

fn demote_block_to_inline(dom: &mut Dom, block: NodeId) {
    if dom.element(block).is_some_and(|e| e.tag == "hr") {
        let sp = dom.text(" ");
        dom.replace(block, sp);
        return;
    }
    if let Some(el) = dom.element_mut(block) {
        "span".clone_into(&mut el.tag);
        el.attrs
            .retain(|(k, _)| matches!(k.as_str(), "id" | "class" | "lang" | "dir" | "title"));
    }
}

/// Enforces XHTML 5 parent-child legality (`<a>`, `<figure>`, `<ul>`/`<ol>`, `<table>`).
pub fn cleanup_structural_validity(dom: &mut Dom, root: NodeId) {
    for id in dom.descendants(root) {
        if id == root || dom.parent(id).is_none() {
            continue;
        }
        let Some(tag) = dom
            .element(id)
            .filter(|e| e.ns == Ns::Html)
            .map(|e| e.tag.clone())
        else {
            continue;
        };
        fix_node_structure(dom, id, &tag);
    }
}

fn fix_node_structure(dom: &mut Dom, id: NodeId, tag: &str) {
    let parent_tag = dom
        .parent(id)
        .and_then(|p| dom.element(p))
        .map(|e| e.tag.as_str());

    match tag {
        "a" if dom.has_ancestor(id, |a| a.tag == "a") => dom.unwrap(id),
        "figcaption" if parent_tag != Some("figure") => demote_to_div(dom, id, "figcaption"),
        "figure" => normalize_figure_captions(dom, id),
        "li" if !matches!(parent_tag, Some("ul" | "ol")) => demote_to_div(dom, id, "li-fallback"),
        "ul" | "ol" => normalize_list_children(dom, id),
        "table" => normalize_table_children(dom, id),
        "tr" if !matches!(parent_tag, Some("table" | "thead" | "tbody" | "tfoot")) => {
            demote_to_div(dom, id, "tr-fallback");
        }
        "td" | "th" if parent_tag != Some("tr") => demote_to_div(dom, id, "td-fallback"),
        _ => {}
    }
}

fn demote_to_div(dom: &mut Dom, id: NodeId, fallback_class: &str) {
    if let Some(el) = dom.element_mut(id) {
        "div".clone_into(&mut el.tag);
        el.attrs
            .retain(|(k, _)| matches!(k.as_str(), "id" | "class" | "lang" | "dir" | "title"));
        if el.attr("class").is_none() {
            el.set_attr("class", fallback_class);
        }
    }
}

fn normalize_figure_captions(dom: &mut Dom, figure_id: NodeId) {
    let caps: Vec<NodeId> = dom
        .children(figure_id)
        .into_iter()
        .filter(|&c| dom.element(c).is_some_and(|e| e.tag == "figcaption"))
        .collect();
    if let Some((&kept, extras)) = caps.split_first() {
        for &extra in extras {
            demote_to_div(dom, extra, "figcaption");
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
        if dom.element(child).is_some_and(|e| e.tag == "caption") {
            if first_cap.is_none() {
                first_cap = Some(child);
            } else {
                dom.unwrap(child);
            }
        }
    }
    if let Some(cap) = first_cap
        && let Some(first) = dom.children(table_id).first().copied()
        && first != cap
    {
        dom.insert_before(first, cap);
    }
}
