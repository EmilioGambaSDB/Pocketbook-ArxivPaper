//! Root element discovery for LaTeXML papers and general local HTML documents.

use crate::dom::{Dom, NodeId, Ns};
use crate::model::{ConvertError, HtmlRootMode};

use super::allowlist::{DROP_SUBTREE_TAGS, has_word};

/// Finds the extractable content root node according to `mode`.
pub(super) fn find_root(dom: &Dom, mode: HtmlRootMode) -> Result<NodeId, ConvertError> {
    match mode {
        HtmlRootMode::LatexMlOnly => find_article(dom).ok_or(ConvertError::NotLatexMl),
        HtmlRootMode::ArticleOrBody => find_article(dom)
            .or_else(|| find_content_root(dom))
            .ok_or(ConvertError::NoContentRoot),
    }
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

fn find_content_root(dom: &Dom) -> Option<NodeId> {
    let mut main_el = None;
    let mut body_el = None;
    for id in dom.descendants(dom.document()) {
        let Some(el) = dom.element(id) else {
            continue;
        };
        if el.ns != Ns::Html || dom.has_ancestor(id, |a| has_word(DROP_SUBTREE_TAGS, &a.tag)) {
            continue;
        }
        match el.tag.as_str() {
            "article" => return Some(id),
            "main" => {
                main_el.get_or_insert(id);
            }
            "body" => {
                body_el.get_or_insert(id);
            }
            _ => {}
        }
    }
    main_el.or(body_el)
}
