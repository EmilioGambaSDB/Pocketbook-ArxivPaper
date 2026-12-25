//! Strict XHTML 5 block-in-inline splitting and demotion pass.

use crate::dom::{Dom, Node, NodeId, NodeKind, Ns};

use super::allowlist::{BLOCK_TAGS, FLOW_PARENTS, INLINE_CONTAINERS, has_word};

/// Splits inline/phrasing containers around block descendants (or demotes blocks inside `<caption>`/`<a>`).
pub fn fix_block_nesting(dom: &mut Dom, root: NodeId) {
    let mut stack = vec![root];
    let mut steps = 0usize;
    while let Some(id) = stack.pop() {
        steps += 1;
        if steps > 500_000 || (dom.parent(id).is_none() && id != root) {
            continue;
        }
        let parent = dom.parent(id);
        let is_block = id != root
            && dom
                .element(id)
                .is_some_and(|e| e.ns == Ns::Html && has_word(BLOCK_TAGS, &e.tag));
        if is_block
            && let Some(p) = parent
            && dom
                .element(p)
                .is_some_and(|e| e.ns == Ns::Html && has_word(INLINE_CONTAINERS, &e.tag))
        {
            if can_hoist_out_of(dom, p, root) && !is_sole_link_block(dom, p, id) {
                let extra = split_inline_around_block(dom, p, id);
                stack.extend(extra);
                stack.push(id);
                stack.push(p);
            } else {
                demote_block_to_inline(dom, id);
                stack.push(id);
            }
            continue;
        }
        stack.extend(dom.children_slice(id).iter().rev().copied());
    }
}

fn is_sole_link_block(dom: &Dom, parent: NodeId, block: NodeId) -> bool {
    dom.element(parent)
        .is_some_and(|e| e.tag == "a" && e.attr("href").is_some())
        && dom.children_slice(parent).iter().all(|&c| {
            c == block
                || matches!(dom.get(c).map(|n| &n.kind), Some(NodeKind::Text(t)) if t.trim().is_empty())
        })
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
            return anc == root;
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

fn split_inline_around_block(dom: &mut Dom, parent: NodeId, block: NodeId) -> Option<NodeId> {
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
    let mut created = None;
    if has_after && let Some(p_el) = dom.element(parent) {
        let attrs = p_el
            .attrs
            .iter()
            .filter(|(k, _)| k != "id")
            .cloned()
            .collect::<Vec<_>>();
        let after_el = dom.el(p_el.tag.clone(), attrs);
        for n in after {
            dom.append(after_el, n);
        }
        dom.insert_after(parent, after_el);
        created = Some(after_el);
    } else {
        for n in after {
            dom.remove(n);
        }
    }
    dom.insert_after(parent, block);
    if !dom.has_meaningful_content(parent) {
        preserve_parent_id(dom, parent, block);
        dom.remove(parent);
    }
    created
}

fn preserve_parent_id(dom: &mut Dom, parent: NodeId, block: NodeId) {
    let Some(pid) = dom
        .element(parent)
        .and_then(|e| e.attr("id"))
        .map(str::to_owned)
    else {
        return;
    };
    if dom.element(block).and_then(|e| e.attr("id")).is_none() {
        if let Some(b_el) = dom.element_mut(block) {
            b_el.set_attr("id", pid);
        }
    } else {
        let anchor = dom.el("span", [("id", pid)]);
        dom.insert_before(block, anchor);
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
