//! Converts LaTeXML hover-footnotes into EPUB 3 popup `<aside epub:type="footnote">` notes.

use crate::dom::{Dom, NodeId};

use super::chapters::DraftChapter;

pub(crate) fn move_footnotes(dom: &mut Dom, chapters: &mut [DraftChapter]) {
    let mut counter = 0usize;
    for ch in chapters {
        let mut notes = Vec::new();
        for &root in &ch.nodes {
            replace_standalone_marks(dom, root);
            extract_full_footnotes(dom, root, &mut counter, &mut notes);
        }
        if !notes.is_empty() {
            ch.nodes.push(build_footnotes_section(dom, &notes));
        }
    }
}

fn replace_standalone_marks(dom: &mut Dom, root: NodeId) {
    let marks: Vec<NodeId> = dom
        .descendants(root)
        .into_iter()
        .filter(|&id| {
            dom.element(id)
                .is_some_and(|e| e.has_class("ltx_note") && e.has_class("ltx_role_footnotemark"))
        })
        .collect();
    for id in marks {
        if dom.parent(id).is_none() {
            continue;
        }
        let label = find_by_class(dom, id, "ltx_note_mark")
            .map(|n| dom.text_content(n).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "*".to_owned());
        let sup = dom.el_text::<&str, &str>("sup", [], &label);
        dom.replace(id, sup);
    }
}

fn extract_full_footnotes(
    dom: &mut Dom,
    root: NodeId,
    counter: &mut usize,
    notes: &mut Vec<NodeId>,
) {
    let note_ids: Vec<NodeId> = dom
        .descendants(root)
        .into_iter()
        .filter(|&id| {
            dom.element(id).is_some_and(|e| {
                e.has_class("ltx_note")
                    && (e.has_class("ltx_role_footnote") || e.has_class("ltx_role_thanks"))
            })
        })
        .collect();

    for note_id in note_ids {
        if dom.parent(note_id).is_none() {
            continue;
        }
        let Some(content_id) = find_by_class(dom, note_id, "ltx_note_content") else {
            continue;
        };
        *counter += 1;
        let label = find_by_class(dom, note_id, "ltx_note_mark")
            .map(|n| dom.text_content(n).trim().to_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| counter.to_string());
        strip_inner_note_noise(dom, content_id);

        let nid = format!("fn{counter}");
        let ref_id = format!("{nid}-ref");
        let a_ref = build_noteref(dom, &nid, &ref_id, &label);
        notes.push(build_aside(dom, &nid, &ref_id, &label, content_id));
        dom.replace(note_id, a_ref);
    }
}

fn strip_inner_note_noise(dom: &mut Dom, content_id: NodeId) {
    let noise: Vec<NodeId> = dom
        .descendants(content_id)
        .into_iter()
        .skip(1)
        .filter(|&d| {
            dom.element(d).is_some_and(|e| {
                e.has_class("ltx_note_mark")
                    || e.has_class("ltx_tag_note")
                    || e.has_class("ltx_note_type")
            })
        })
        .collect();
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

fn build_aside(dom: &mut Dom, nid: &str, ref_id: &str, label: &str, content_id: NodeId) -> NodeId {
    let aside = dom.el(
        "aside",
        [
            ("id", nid),
            ("class", "footnote"),
            ("epub:type", "footnote"),
        ],
    );
    let p = dom.el::<&str, &str>("p", []);
    let back = dom.el_text("a", [("href", format!("#{ref_id}"))], label);
    let sp = dom.text(" ");
    dom.append(p, back);
    dom.append(p, sp);
    dom.reparent_children(content_id, p);
    dom.append(aside, p);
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
    dom.descendants(root)
        .into_iter()
        .skip(1)
        .find(|&id| dom.element(id).is_some_and(|e| e.has_class(cls)))
}
