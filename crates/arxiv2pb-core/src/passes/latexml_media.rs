//! Pre-sanitization LaTeXML media normalization: `<svg><foreignObject>` unwrapping and `<object>`/`<embed>` -> `<img>`.

use crate::dom::{Dom, NodeId};

use super::allowlist::parse_positive_int;

/// Unwraps LaTeXML `<svg class="ltx_picture"><foreignObject>...</foreignObject></svg>` wrappers
/// containing embedded media or mostly HTML text so `resvg` never silently drops them.
pub fn unwrap_foreign_object_svgs(dom: &mut Dom, article: NodeId) {
    let mut svgs = Vec::new();
    let mut stack = vec![article];
    while let Some(id) = stack.pop() {
        let Some(el) = dom.element(id) else {
            if let Some(n) = dom.get(id) {
                stack.extend(n.children.iter().rev().copied());
            }
            continue;
        };
        if el.tag == "math" {
            continue;
        }
        if el.tag == "svg" {
            svgs.push(id);
            continue;
        }
        stack.extend(dom.children_slice(id).iter().rev().copied());
    }

    for svg_id in svgs {
        if dom.parent(svg_id).is_none() {
            continue;
        }
        let (fos, has_media, primitives) = inspect_svg_contents(dom, svg_id);
        if !fos.is_empty() && (has_media || primitives <= 2) {
            let div = dom.el("div", [("class", "ltx_picture_fallback")]);
            if let Some(id_val) = dom
                .element(svg_id)
                .and_then(|e| e.attr("id"))
                .map(str::to_owned)
                && let Some(el) = dom.element_mut(div)
            {
                el.set_attr("id", id_val);
            }
            for fo in fos {
                dom.reparent_children(fo, div);
            }
            dom.replace(svg_id, div);
        }
    }
}

fn inspect_svg_contents(dom: &Dom, svg_id: NodeId) -> (Vec<NodeId>, bool, usize) {
    let mut fos = Vec::new();
    let mut has_media = false;
    let mut primitives = 0usize;
    let mut stack = dom.children(svg_id);
    while let Some(d) = stack.pop() {
        let Some(el) = dom.element(d) else {
            continue;
        };
        let low = el.tag.to_ascii_lowercase();
        if low == "svg" {
            continue;
        }
        match low.as_str() {
            "foreignobject" => fos.push(d),
            "img" | "object" | "embed" => has_media = true,
            "path" | "line" | "rect" | "circle" | "ellipse" | "polygon" | "polyline" | "text" => {
                primitives += 1;
            }
            _ => {}
        }
        if low != "foreignobject" {
            stack.extend(dom.children_slice(d).iter().rev().copied());
        }
    }
    (fos, has_media, primitives)
}

/// Converts LaTeXML `<object data="...">` and `<embed src="...">` figures into `<img src="...">`.
pub fn convert_objects_and_embeds(dom: &mut Dom, article: NodeId) {
    let nodes: Vec<NodeId> = dom
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            dom.element(id)
                .is_some_and(|e| matches!(e.tag.as_str(), "object" | "embed"))
        })
        .collect();

    for id in nodes {
        if dom.parent(id).is_none() {
            continue;
        }
        let Some(el) = dom.element(id) else {
            continue;
        };
        let is_object = el.tag == "object";
        let Some(src) = el
            .attr("data")
            .or_else(|| el.attr("src"))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
        else {
            if is_object {
                dom.unwrap(id);
            } else {
                dom.remove(id);
            }
            continue;
        };
        let alt = el.attr("alt").unwrap_or("figure").to_owned();
        let elem_id = el.attr("id").map(str::to_owned);
        let width = el.attr("width").and_then(parse_positive_int);
        let img = dom.el(
            "img",
            [
                ("src", src),
                ("alt", alt),
                ("class", "ltx_graphics".to_owned()),
            ],
        );
        if let Some(img_el) = dom.element_mut(img) {
            if let Some(eid) = elem_id {
                img_el.set_attr("id", eid);
            }
            if let Some(w) = width {
                img_el.set_attr("width", w);
            }
        }
        dom.replace(id, img);
    }
}
