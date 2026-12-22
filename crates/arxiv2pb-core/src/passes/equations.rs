//! Flattens LaTeXML equation layout tables into reflowable centered `<div class="equation">` blocks.

use crate::dom::{Dom, NodeId};

pub fn flatten_equation_tables(dom: &mut Dom, root: NodeId) {
    let mut tables = Vec::new();
    let mut stack = vec![root];
    while let Some(id) = stack.pop() {
        if is_eqn_table(dom, id) {
            tables.push(id);
            continue;
        }
        stack.extend(dom.children_slice(id).iter().rev().copied());
    }

    for table_id in tables {
        if dom.parent(table_id).is_none() {
            continue;
        }
        let block = build_equation_block(dom, table_id);
        dom.replace(table_id, block);
    }
}

fn is_eqn_table(dom: &Dom, id: NodeId) -> bool {
    dom.element(id).is_some_and(|el| {
        el.tag == "table"
            && (el.has_class("ltx_equation")
                || el.has_class("ltx_equationgroup")
                || el.has_class("ltx_eqn_table"))
    })
}

fn direct_table_rows(dom: &Dom, table_id: NodeId) -> Vec<NodeId> {
    let mut rows = Vec::new();
    for child in dom.children(table_id) {
        match dom.element(child).map(|e| e.tag.as_str()) {
            Some("tr") => rows.push(child),
            Some("thead" | "tbody" | "tfoot") => {
                for sub in dom.children(child) {
                    if dom.element(sub).is_some_and(|e| e.tag == "tr") {
                        rows.push(sub);
                    }
                }
            }
            _ => {}
        }
    }
    rows
}

fn build_equation_block(dom: &mut Dom, table_id: NodeId) -> NodeId {
    let block = dom.el("div", [("class", "equation")]);
    copy_id(dom, table_id, block);

    for row_id in direct_table_rows(dom, table_id) {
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
    let mut eqnos = Vec::new();

    for cell_id in dom.children(row_id) {
        let Some(cell) = dom.element(cell_id) else {
            continue;
        };
        if !matches!(cell.tag.as_str(), "td" | "th") {
            continue;
        }
        let cell_eid = cell.attr("id").map(str::to_owned);
        if cell.has_class("ltx_eqn_eqno") {
            if dom.has_meaningful_content(cell_id) {
                let span = dom.el("span", [("class", "eqno")]);
                if let Some(id) = cell_eid
                    && let Some(el) = dom.element_mut(span)
                {
                    el.set_attr("id", id);
                }
                dom.reparent_children(cell_id, span);
                eqnos.push(span);
            }
        } else {
            if let Some(id) = cell_eid {
                if dom.element(line).and_then(|e| e.attr("id")).is_none() {
                    if let Some(el) = dom.element_mut(line) {
                        el.set_attr("id", id);
                    }
                } else {
                    let anchor = dom.el("span", [("id", id)]);
                    dom.append(line, anchor);
                }
            }
            dom.reparent_children(cell_id, line);
        }
    }

    for span in eqnos {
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
