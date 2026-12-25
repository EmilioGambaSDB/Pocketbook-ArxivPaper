//! Converts LaTeXML hover-footnotes into EPUB 3 popup `<aside epub:type="footnote">` notes.

use std::collections::HashSet;

use crate::dom::{Dom, NodeId};

use super::chapters::DraftChapter;

pub(crate) fn move_footnotes(dom: &mut Dom, chapters: &mut [DraftChapter]) {
    let mut used_ids: HashSet<String> = HashSet::new();
    for ch in chapters.iter() {
        for id in dom.descendants(ch.root) {
            if let Some(eid) = dom.element(id).and_then(|e| e.attr("id")) {
                used_ids.insert(eid.to_owned());
            }
        }
    }
    let mut counter = 0usize;
    for ch in chapters {
        let mut notes = Vec::new();
        replace_standalone_marks(dom, ch.root);
        extract_full_footnotes(dom, ch.root, &mut counter, &mut used_ids, &mut notes);
        if !notes.is_empty() {
            let sec = build_footnotes_section(dom, &notes);
            dom.append(ch.root, sec);
        }
    }
}

fn next_free_fn_ids(counter: &mut usize, used: &mut HashSet<String>) -> (String, String) {
    loop {
        *counter += 1;
        let nid = format!("fn{counter}");
        let ref_id = format!("{nid}-ref");
        if !used.contains(&nid) && !used.contains(&ref_id) {
            used.insert(nid.clone());
            used.insert(ref_id.clone());
            return (nid, ref_id);
        }
    }
}

fn replace_standalone_marks(dom: &mut Dom, root: NodeId) {
    let mut marks = Vec::new();
    let mut stack = dom.children(root);
    while let Some(id) = stack.pop() {
        if dom
            .element(id)
            .is_some_and(|e| e.has_class("ltx_note") && e.has_class("ltx_role_footnotemark"))
        {
            marks.push(id);
            continue;
        }
        stack.extend(dom.children_slice(id).iter().rev().copied());
    }
    for id in marks {
        let label = find_by_class(dom, id, "ltx_note_mark")
            .map(|n| dom.text_content(n).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "*".to_owned());
        let sup = dom.el_text::<&str, &str>("sup", [], &label);
        if let Some(eid) = dom
            .element(id)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned)
            && let Some(el) = dom.element_mut(sup)
        {
            el.set_attr("id", eid);
        }
        dom.replace(id, sup);
    }
}

fn extract_full_footnotes(
    dom: &mut Dom,
    root: NodeId,
    counter: &mut usize,
    used_ids: &mut HashSet<String>,
    notes: &mut Vec<NodeId>,
) {
    let mut stack = dom.children(root);
    while let Some(note_id) = stack.pop() {
        let is_note = dom.element(note_id).is_some_and(|e| {
            e.has_class("ltx_note")
                && (e.has_class("ltx_role_footnote") || e.has_class("ltx_role_thanks"))
        });
        if !is_note {
            stack.extend(dom.children_slice(note_id).iter().rev().copied());
            continue;
        }
        let Some(content_id) = find_by_class(dom, note_id, "ltx_note_content") else {
            continue;
        };
        let (nid, ref_id) = next_free_fn_ids(counter, used_ids);
        let label = find_by_class(dom, note_id, "ltx_note_mark")
            .map(|n| dom.text_content(n).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| counter.to_string());
        let orig_id = dom
            .element(note_id)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned);
        strip_inner_note_noise(dom, content_id);

        let a_ref = build_noteref(dom, &nid, &ref_id, &label);
        notes.push(build_aside(dom, &nid, &ref_id, &label, orig_id, content_id));
        dom.replace(note_id, a_ref);
    }
}

fn strip_inner_note_noise(dom: &mut Dom, content_id: NodeId) {
    let mut noise = Vec::new();
    let mut stack = dom.children(content_id);
    while let Some(d) = stack.pop() {
        let Some(el) = dom.element(d) else {
            continue;
        };
        if el.has_class("ltx_note") {
            continue;
        }
        if el.has_class("ltx_note_mark")
            || el.has_class("ltx_tag_note")
            || el.has_class("ltx_note_type")
        {
            noise.push(d);
            continue;
        }
        stack.extend(dom.children_slice(d).iter().rev().copied());
    }
    for n in noise {
        dom.remove(n);
    }
}

fn build_noteref(dom: &mut Dom, nid: &str, ref_id: &str, label: &str) -> NodeId {
    let a = dom.el(
        "a",
        [
            ("href", format!("#{nid}")),
            ("id", ref_id.to_owned()),
            ("class", "noteref".to_owned()),
            ("epub:type", "noteref".to_owned()),
        ],
    );
    let sup = dom.el_text::<&str, &str>("sup", [], label);
    dom.append(a, sup);
    a
}

fn build_aside(
    dom: &mut Dom,
    nid: &str,
    ref_id: &str,
    label: &str,
    orig_id: Option<String>,
    content_id: NodeId,
) -> NodeId {
    let aside = dom.el(
        "aside",
        [
            ("id", nid),
            ("class", "footnote"),
            ("epub:type", "footnote"),
        ],
    );
    let back = dom.el_text("a", [("href", format!("#{ref_id}"))], label);
    let sp = dom.text(" ");
    let first_p = dom
        .children_slice(content_id)
        .iter()
        .copied()
        .find(|&c| dom.element(c).is_some_and(|e| e.tag == "p"));
    if let Some(p) = first_p
        && let Some(&first_kid) = dom.children_slice(p).first()
    {
        dom.insert_before(first_kid, back);
        dom.insert_after(back, sp);
        dom.reparent_children(content_id, aside);
    } else {
        let p = dom.el::<&str, &str>("p", []);
        dom.append(p, back);
        dom.append(p, sp);
        dom.reparent_children(content_id, p);
        dom.append(aside, p);
    }
    if let Some(oid) = orig_id
        && oid != nid
        && oid != ref_id
    {
        let anchor = dom.el("span", [("id", oid)]);
        dom.append(aside, anchor);
    }
    aside
}

fn build_footnotes_section(dom: &mut Dom, notes: &[NodeId]) -> NodeId {
    let sec = dom.el(
        "section",
        [("class", "footnotes"), ("epub:type", "footnotes")],
    );
    let hr = dom.el::<&str, &str>("hr", []);
    dom.append(sec, hr);
    for &aside in notes {
        dom.append(sec, aside);
    }
    sec
}

fn find_by_class(dom: &Dom, root: NodeId, cls: &str) -> Option<NodeId> {
    let mut stack = dom.children(root);
    while let Some(id) = stack.pop() {
        let Some(el) = dom.element(id) else {
            continue;
        };
        if el.has_class(cls) {
            return Some(id);
        }
        if !el.has_class("ltx_note") {
            stack.extend(dom.children_slice(id).iter().rev().copied());
        }
    }
    None
}
