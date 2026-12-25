//! MathML, SVG, `<img>`, and HTML-attribute sanitization helpers invoked by [`super::sanitize`].

use crate::dom::{Dom, NodeId, Ns};

use super::allowlist::{
    ALLOWED_MATHML_ATTRS, ALLOWED_MATHML_TAGS, ALLOWED_SVG_ATTRS, ALLOWED_SVG_TAGS, clean_id_attr,
    filter_html_attr, has_word, is_allowed_img_src,
};
use super::sanitize::{push_kids, unwrap_and_push};

pub(super) fn sanitize_mathml_node(
    dom: &mut Dom,
    id: NodeId,
    lower: String,
    in_svg: bool,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    if !has_word(ALLOWED_MATHML_TAGS, &lower) {
        if lower == "annotation-xml" {
            dom.remove(id);
        } else {
            unwrap_and_push(dom, id, true, in_svg, stack);
        }
        return;
    }
    if let Some(el) = dom.element_mut(id) {
        el.ns = Ns::MathMl;
        el.tag = lower;
        let old = std::mem::take(&mut el.attrs);
        el.attrs = old
            .into_iter()
            .filter_map(|(k, v)| filter_mathml_attr(k, v))
            .collect();
    }
    push_kids(dom, id, true, false, stack);
}

fn filter_mathml_attr(k: String, v: String) -> Option<(String, String)> {
    if !has_word(ALLOWED_MATHML_ATTRS, &k) {
        return None;
    }
    match k.as_str() {
        "id" => clean_id_attr(&v).map(|c| (k, c)),
        "dir" => matches!(v.trim(), "ltr" | "rtl").then(|| (k, v.trim().to_owned())),
        "display" => matches!(v.trim(), "block" | "inline").then(|| (k, v.trim().to_owned())),
        _ => Some((k, v)),
    }
}

pub(super) fn sanitize_svg_node(dom: &mut Dom, id: NodeId, stack: &mut Vec<(NodeId, bool, bool)>) {
    if !dom
        .element(id)
        .is_some_and(|e| has_word(ALLOWED_SVG_TAGS, &e.tag))
    {
        dom.remove(id);
        return;
    }
    let Some(el) = dom.element_mut(id) else {
        return;
    };
    el.ns = Ns::Svg;
    let style = el.attr("style").unwrap_or("").to_owned();
    let (fill_none, stroke_none) = extract_safe_svg_none_styles(&style);
    let old = std::mem::take(&mut el.attrs);
    el.attrs = old
        .into_iter()
        .filter_map(|(k, v)| {
            if !has_word(ALLOWED_SVG_ATTRS, &k) || !is_safe_svg_attr_value(&v) {
                return None;
            }
            if k == "id" {
                clean_id_attr(&v).map(|c| (k, c))
            } else {
                Some((k, v))
            }
        })
        .collect();
    if fill_none && el.attr("fill").is_none() {
        el.set_attr("fill", "none");
    }
    if stroke_none && el.attr("stroke").is_none() {
        el.set_attr("stroke", "none");
    }
    push_kids(dom, id, false, true, stack);
}

fn is_safe_svg_attr_value(val: &str) -> bool {
    let compact: String = val
        .chars()
        .filter(|c| !c.is_ascii_control() && !c.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_lowercase();
    if ["javascript:", "vbscript:", "data:", "file:"]
        .iter()
        .any(|bad| compact.contains(bad))
    {
        return false;
    }
    let mut rest = compact.as_str();
    while let Some(pos) = rest.find("url(") {
        let after = &rest[pos + 4..];
        let Some(end) = after.find(')') else {
            return false;
        };
        let target = after[..end].trim_matches(|c| matches!(c, '\'' | '"'));
        if !target.starts_with('#') || target.len() < 2 || target[1..].contains(['#', ':']) {
            return false;
        }
        rest = &after[end + 1..];
    }
    true
}

fn extract_safe_svg_none_styles(style: &str) -> (bool, bool) {
    let (mut fill_none, mut stroke_none) = (false, false);
    for decl in style.split(';') {
        if let Some((k, v)) = decl.split_once(':')
            && v.trim().eq_ignore_ascii_case("none")
        {
            fill_none |= k.trim().eq_ignore_ascii_case("fill");
            stroke_none |= k.trim().eq_ignore_ascii_case("stroke");
        }
    }
    (fill_none, stroke_none)
}

pub(super) fn sanitize_img(dom: &mut Dom, id: NodeId) {
    let safe_src = dom
        .element(id)
        .and_then(|e| e.attr("src"))
        .map(|s| {
            s.chars()
                .filter(|c| !c.is_ascii_control())
                .collect::<String>()
        })
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && is_allowed_img_src(s));
    let Some(src) = safe_src else {
        dom.remove(id);
        return;
    };
    retain_html_attrs(dom, id, "img");
    if let Some(el) = dom.element_mut(id) {
        el.set_attr("src", src);
        if el.attr("alt").is_none() {
            el.set_attr("alt", "figure");
        }
    }
}

pub(super) fn retain_html_attrs(dom: &mut Dom, id: NodeId, tag: &str) {
    if let Some(el) = dom.element_mut(id) {
        let old = std::mem::take(&mut el.attrs);
        el.attrs = old
            .into_iter()
            .filter_map(|(k, v)| filter_html_attr(&k, &v, tag))
            .collect();
    }
}
