//! Strict allowlist sanitizer for untrusted LaTeXML HTML documents.

use url::Url;

use crate::dom::{Dom, NodeId, Ns};
use crate::model::{ConvertError, PaperMeta};

use super::allowlist::{
    ALLOWED_HTML_TAGS, DROP_SUBTREE_TAGS, REMOVE_CLASSES, REMOVE_IDS, clean_id_attr, has_word,
    sanitize_anchor_href,
};
use super::latexml_media::{convert_objects_and_embeds, unwrap_foreign_object_svgs};
use super::sanitize_foreign::{
    retain_html_attrs, sanitize_img, sanitize_mathml_node, sanitize_svg_node,
};

/// Locates `.ltx_document`, resolves a same-origin `<base href>`, and runs the allowlist sanitizer.
pub fn extract_and_sanitize(
    dom: &mut Dom,
    page_url: &str,
    meta: &PaperMeta,
) -> Result<(NodeId, String), ConvertError> {
    let article = find_article(dom).ok_or(ConvertError::NotLatexMl)?;
    let effective_base = resolve_same_origin_base(dom, page_url);

    unwrap_foreign_object_svgs(dom, article);
    convert_objects_and_embeds(dom, article);
    sanitize_subtree(dom, article, &effective_base, meta);

    Ok((article, effective_base))
}

fn find_article(dom: &Dom) -> Option<NodeId> {
    let mut fallback = None;
    for id in dom.descendants(dom.document()) {
        if let Some(el) = dom.element(id)
            && el.ns == Ns::Html
            && matches!(
                el.tag.as_str(),
                "article" | "div" | "main" | "section" | "body"
            )
            && el.has_class("ltx_document")
        {
            if el.tag == "article" {
                return Some(id);
            }
            fallback.get_or_insert(id);
        }
    }
    fallback
}

/// Accepts `<base href>` inside `<head>` ONLY when it resolves to the exact same origin with no userinfo.
fn resolve_same_origin_base(dom: &Dom, page_url: &str) -> String {
    let Ok(base) = Url::parse(page_url) else {
        return page_url.to_owned();
    };
    let mut stack = vec![(dom.document(), false)];
    while let Some((id, in_head)) = stack.pop() {
        let Some(el) = dom.element(id) else {
            stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, in_head)));
            continue;
        };
        let now_head = in_head || (el.ns == Ns::Html && el.tag == "head");
        if now_head
            && el.ns == Ns::Html
            && el.tag == "base"
            && let Some(href) = el.attr("href")
        {
            if let Ok(joined) = base.join(href.trim())
                && joined.origin() == base.origin()
                && joined.username().is_empty()
                && joined.password().is_none()
            {
                return joined.into();
            }
            break;
        }
        if el.ns != Ns::Html || el.tag != "body" {
            stack.extend(dom.children_slice(id).iter().rev().map(|&c| (c, now_head)));
        }
    }
    page_url.to_owned()
}

fn sanitize_subtree(dom: &mut Dom, article: NodeId, base: &str, meta: &PaperMeta) {
    let mut stack = Vec::new();
    sanitize_html_element(dom, article, base, meta, &mut stack);
    while let Some((id, in_math, in_svg)) = stack.pop() {
        sanitize_one_node(dom, id, in_math, in_svg, base, meta, &mut stack);
    }
}

pub(super) fn push_kids(
    dom: &Dom,
    id: NodeId,
    in_math: bool,
    in_svg: bool,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    stack.extend(
        dom.children_slice(id)
            .iter()
            .rev()
            .map(|&c| (c, in_math, in_svg)),
    );
}

pub(super) fn unwrap_and_push(
    dom: &mut Dom,
    id: NodeId,
    in_math: bool,
    in_svg: bool,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    let kids = dom.children(id);
    dom.unwrap(id);
    stack.extend(kids.into_iter().rev().map(|c| (c, in_math, in_svg)));
}

fn sanitize_one_node(
    dom: &mut Dom,
    id: NodeId,
    in_math: bool,
    in_svg: bool,
    base: &str,
    meta: &PaperMeta,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    let Some(el) = dom.element(id) else {
        return;
    };
    let lower = el.tag.to_ascii_lowercase();
    let cls_raw = el.attr("class").unwrap_or("");
    let is_chrome = cls_raw
        .split_ascii_whitespace()
        .any(|c| has_word(REMOVE_CLASSES, c))
        || el
            .attr("id")
            .is_some_and(|v| has_word(REMOVE_IDS, v.trim()));
    if is_chrome || has_word(DROP_SUBTREE_TAGS, &lower) {
        dom.remove(id);
        return;
    }
    if cls_raw.split_ascii_whitespace().any(|c| c == "ltx_ERROR") {
        unwrap_and_push(dom, id, in_math, in_svg, stack);
        return;
    }
    let ns = el.ns;
    if in_math || ns == Ns::MathMl {
        sanitize_mathml_node(dom, id, lower, in_svg, stack);
    } else if in_svg || ns == Ns::Svg {
        sanitize_svg_node(dom, id, stack);
    } else {
        sanitize_html_node(dom, id, lower, base, meta, stack);
    }
}

fn sanitize_html_node(
    dom: &mut Dom,
    id: NodeId,
    lower: String,
    base: &str,
    meta: &PaperMeta,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    if !has_word(ALLOWED_HTML_TAGS, &lower) {
        unwrap_and_push(dom, id, false, false, stack);
        return;
    }
    let next_ns = match lower.as_str() {
        "math" => Ns::MathMl,
        "svg" => Ns::Svg,
        _ => Ns::Html,
    };
    if let Some(el) = dom.element_mut(id) {
        el.ns = next_ns;
        el.tag = lower;
    }
    match next_ns {
        Ns::MathMl => sanitize_mathml_node(dom, id, "math".to_owned(), false, stack),
        Ns::Svg => sanitize_svg_node(dom, id, stack),
        _ => sanitize_html_element(dom, id, base, meta, stack),
    }
}

fn sanitize_html_element(
    dom: &mut Dom,
    id: NodeId,
    base: &str,
    meta: &PaperMeta,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    let Some(tag) = dom.element(id).map(|e| e.tag.clone()) else {
        return;
    };
    match tag.as_str() {
        "a" => sanitize_anchor(dom, id, base, meta, stack),
        "img" => sanitize_img(dom, id),
        _ => {
            retain_html_attrs(dom, id, &tag);
            push_kids(dom, id, false, false, stack);
        }
    }
}

fn sanitize_anchor(
    dom: &mut Dom,
    id: NodeId,
    base: &str,
    meta: &PaperMeta,
    stack: &mut Vec<(NodeId, bool, bool)>,
) {
    let Some(el) = dom.element(id) else {
        return;
    };
    let safe_href = el
        .attr("href")
        .and_then(|h| sanitize_anchor_href(h, base, meta));
    let clean_id = el.attr("id").and_then(clean_id_attr);
    if let Some(href) = safe_href {
        retain_html_attrs(dom, id, "a");
        if let Some(el) = dom.element_mut(id) {
            el.set_attr("href", href);
        }
        push_kids(dom, id, false, false, stack);
    } else if let Some(cid) = clean_id {
        retain_html_attrs(dom, id, "span");
        if let Some(el) = dom.element_mut(id) {
            "span".clone_into(&mut el.tag);
            el.set_attr("id", cid);
        }
        push_kids(dom, id, false, false, stack);
    } else {
        unwrap_and_push(dom, id, false, false, stack);
    }
}
