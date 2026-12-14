//! Flattens LaTeXML equation layout tables into reflowable centered `<div class="equation">` blocks.

use crate::dom::{Dom, NodeId};

pub fn flatten_equation_tables(dom: &mut Dom, root: NodeId) {
    let tables: Vec<NodeId> = dom
        .descendants(root)
        .into_iter()
        .filter(|&id| is_outer_equation_table(dom, id))
        .collect();

    for table_id in tables {
        if dom.parent(table_id).is_none() {
            continue;
        }
        let block = build_equation_block(dom, table_id);
        dom.replace(table_id, block);
    }
}

fn is_outer_equation_table(dom: &Dom, id: NodeId) -> bool {
    let is_eqn = dom.element(id).is_some_and(|el| {
        el.tag == "table"
            && (el.has_class("ltx_equation")
                || el.has_class("ltx_equationgroup")
                || el.has_class("ltx_eqn_table"))
    });
    is_eqn && !dom.has_ancestor(id, |a| a.tag == "table" && a.has_class_prefix("ltx_eqn"))
}

fn build_equation_block(dom: &mut Dom, table_id: NodeId) -> NodeId {
    let block = dom.el("div", [("class", "equation")]);
    copy_id(dom, table_id, block);

    let rows: Vec<NodeId> = dom
        .descendants(table_id)
        .into_iter()
        .filter(|&id| dom.element(id).is_some_and(|e| e.tag == "tr"))
        .collect();

    for row_id in rows {
        let line = build_equation_line(dom, row_id);
        if dom.has_meaningful_content(line) {
            dom.append(block, line);
        }
    }
    block
}

fn build_equation_line(dom: &mut Dom, row_id: NodeId) -> NodeId {
    let line = dom.el("div", [("class", "eq-line")]);
    copy_id(dom, row_id, line);
    let mut eqno: Option<String> = None;

    for cell_id in dom.children(row_id) {
        let Some(cell) = dom.element(cell_id) else {
            continue;
        };
        if !matches!(cell.tag.as_str(), "td" | "th") {
            continue;
        }
        if cell.has_class("ltx_eqn_eqno") {
            let txt = dom.text_content(cell_id).trim().to_owned();
            if !txt.is_empty() {
                eqno = Some(txt);
            }
        } else {
            dom.reparent_children(cell_id, line);
        }
    }

    if let Some(num) = eqno {
        let span = dom.el_text("span", [("class", "eqno")], num);
        dom.append(line, span);
    }
    line
}

fn copy_id(dom: &mut Dom, from: NodeId, to: NodeId) {
    if let Some(id_val) = dom
        .element(from)
        .and_then(|e| e.attr("id"))
        .map(str::to_owned)
        && let Some(el) = dom.element_mut(to)
    {
        el.set_attr("id", id_val);
    }
}
