//! Strict allowlist sanitizer for untrusted LaTeXML HTML documents.

use url::Url;

use crate::dom::{Dom, NodeId, Ns};
use crate::model::{ConvertError, PaperMeta};

use super::allowlist::{
    ALLOWED_HTML_TAGS, ALLOWED_MATHML_ATTRS, ALLOWED_MATHML_TAGS, ALLOWED_SVG_ATTRS,
    ALLOWED_SVG_TAGS, DROP_SUBTREE_TAGS, REMOVE_CLASSES, REMOVE_IDS, clean_id_attr,
    filter_html_attr, has_word, is_allowed_img_src, sanitize_anchor_href,
};
use super::latexml_media::{convert_objects_and_embeds, unwrap_foreign_object_svgs};

/// Locates `.ltx_document`, resolves a same-origin `<base href>`, and runs the allowlist sanitizer.
pub fn extract_and_sanitize(
    dom: &mut Dom,
    page_url: &str,
    meta: &PaperMeta,
) -> Result<(NodeId, String), ConvertError> {
    let effective_base = resolve_same_origin_base(dom, page_url);
    let article = find_article(dom).ok_or(ConvertError::NotLatexMl)?;

    unwrap_foreign_object_svgs(dom, article);
    convert_objects_and_embeds(dom, article);
    sanitize_subtree(dom, article, &effective_base, meta);

    Ok((article, effective_base))
}

fn find_article(dom: &Dom) -> Option<NodeId> {
    let mut fallback = None;
    for id in dom.descendants(dom.document()) {
        if let Some(el) = dom.element(id)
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

/// Accepts `<base href>` ONLY when it resolves to the exact same scheme, host, and port as `page_url`.
fn resolve_same_origin_base(dom: &Dom, page_url: &str) -> String {
    let Ok(base) = Url::parse(page_url) else {
        return page_url.to_owned();
    };
    for id in dom.descendants(dom.document()) {
        if let Some(el) = dom.element(id)
            && el.tag == "base"
            && let Some(href) = el.attr("href")
        {
            if let Ok(joined) = base.join(href.trim())
                && joined.scheme() == base.scheme()
                && joined.host_str() == base.host_str()
                && joined.port() == base.port()
            {
                return joined.into();
            }
            break;
        }
    }
    page_url.to_owned()
}

fn sanitize_subtree(dom: &mut Dom, article: NodeId, base: &str, meta: &PaperMeta) {
    for id in dom.descendants(article) {
        if id == article {
            sanitize_html_element(dom, id, base, meta);
            continue;
        }
        if dom.parent(id).is_none() {
            continue;
        }
        sanitize_one_node(dom, id, base, meta);
    }
}

fn sanitize_one_node(dom: &mut Dom, id: NodeId, base: &str, meta: &PaperMeta) {
    let Some(el) = dom.element(id) else {
        return;
    };
    let lower = el.tag.to_ascii_lowercase();
    let is_chrome = REMOVE_CLASSES
        .split_ascii_whitespace()
        .any(|c| el.has_class(c))
        || el.attr("id").is_some_and(|v| has_word(REMOVE_IDS, v));
    if is_chrome || has_word(DROP_SUBTREE_TAGS, &lower) {
        dom.remove(id);
        return;
    }
    if el.has_class("ltx_ERROR") {
        dom.unwrap(id);
        return;
    }

    let in_math = el.ns == Ns::MathMl || dom.has_ancestor(id, |a| a.tag == "math");
    let in_svg = !in_math && (el.ns == Ns::Svg || dom.has_ancestor(id, |a| a.tag == "svg"));
    if in_math {
        sanitize_mathml_node(dom, id, lower);
    } else if in_svg {
        sanitize_svg_node(dom, id);
    } else {
        sanitize_html_node(dom, id, lower, base, meta);
    }
}

fn sanitize_mathml_node(dom: &mut Dom, id: NodeId, lower: String) {
    if !has_word(ALLOWED_MATHML_TAGS, &lower) {
        if lower == "annotation-xml" {
            dom.remove(id);
        } else {
            dom.unwrap(id);
        }
        return;
    }
    if let Some(el) = dom.element_mut(id) {
        el.ns = Ns::MathMl;
        el.tag = lower;
        el.attrs.retain(|(k, _)| has_word(ALLOWED_MATHML_ATTRS, k));
    }
}

fn sanitize_svg_node(dom: &mut Dom, id: NodeId) {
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
    el.attrs.retain(|(k, v)| {
        let low = v.to_ascii_lowercase();
        has_word(ALLOWED_SVG_ATTRS, k)
            && !low.contains("url(http")
            && !low.contains("url(file")
            && !low.contains("javascript:")
    });
    if fill_none && el.attr("fill").is_none() {
        el.set_attr("fill", "none");
    }
    if stroke_none && el.attr("stroke").is_none() {
        el.set_attr("stroke", "none");
    }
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

fn sanitize_html_node(dom: &mut Dom, id: NodeId, lower: String, base: &str, meta: &PaperMeta) {
    if !has_word(ALLOWED_HTML_TAGS, &lower) {
        dom.unwrap(id);
        return;
    }
    if let Some(el) = dom.element_mut(id) {
        el.ns = match lower.as_str() {
            "math" => Ns::MathMl,
            "svg" => Ns::Svg,
            _ => Ns::Html,
        };
        el.tag = lower;
    }
    sanitize_html_element(dom, id, base, meta);
}

fn sanitize_html_element(dom: &mut Dom, id: NodeId, base: &str, meta: &PaperMeta) {
    let Some(tag) = dom.element(id).map(|e| e.tag.clone()) else {
        return;
    };
    match tag.as_str() {
        "a" => sanitize_anchor(dom, id, base, meta),
        "img" => sanitize_img(dom, id),
        _ => retain_html_attrs(dom, id, &tag),
    }
}

fn sanitize_anchor(dom: &mut Dom, id: NodeId, base: &str, meta: &PaperMeta) {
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
    } else if let Some(cid) = clean_id {
        if let Some(el) = dom.element_mut(id) {
            "span".clone_into(&mut el.tag);
            el.attrs.retain(|(k, _)| k == "class");
            el.set_attr("id", cid);
        }
    } else {
        dom.unwrap(id);
    }
}

fn sanitize_img(dom: &mut Dom, id: NodeId) {
    let safe_src = dom
        .element(id)
        .and_then(|e| e.attr("src"))
        .map(str::trim)
        .filter(|s| !s.is_empty() && is_allowed_img_src(s))
        .map(str::to_owned);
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

fn retain_html_attrs(dom: &mut Dom, id: NodeId, tag: &str) {
    if let Some(el) = dom.element_mut(id) {
        let old = std::mem::take(&mut el.attrs);
        el.attrs = old
            .into_iter()
            .filter_map(|(k, v)| filter_html_attr(&k, &v, tag))
            .collect();
    }
}
