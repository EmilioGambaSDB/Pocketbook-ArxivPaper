//! Strict XML 1.0 / XHTML 5 serializer for [`Dom`] subtrees.

use super::{Dom, Element, NodeId, NodeKind, Ns};

/// Serializes `node_id` and its descendants as valid XML-escaped XHTML 5.
pub fn serialize_node(
    dom: &Dom,
    node_id: NodeId,
    out: &mut String,
    has_mathml: &mut bool,
    has_svg: &mut bool,
) {
    let Some(node) = dom.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Document => {
            for &child in &node.children {
                serialize_node(dom, child, out, has_mathml, has_svg);
            }
        }
        NodeKind::Comment => {}
        NodeKind::Text(text) => push_xml_text(out, text),
        NodeKind::Element(el) => {
            serialize_element(dom, el, &node.children, out, has_mathml, has_svg);
        }
    }
}

fn serialize_element(
    dom: &Dom,
    el: &Element,
    children: &[NodeId],
    out: &mut String,
    has_mathml: &mut bool,
    has_svg: &mut bool,
) {
    let tag = el.tag.as_str();
    *has_mathml |= tag == "math";
    *has_svg |= tag == "svg";

    out.push('<');
    out.push_str(tag);
    write_attrs(el, out);

    let is_void = el.ns == Ns::Html
        && matches!(
            tag,
            "area" | "base" | "br" | "col" | "hr" | "img" | "link" | "meta" | "wbr"
        );
    if is_void || (children.is_empty() && matches!(el.ns, Ns::Svg | Ns::MathMl)) {
        out.push_str("/>");
        return;
    }

    out.push('>');
    for &child in children {
        serialize_node(dom, child, out, has_mathml, has_svg);
    }
    out.push_str("</");
    out.push_str(tag);
    out.push('>');
}

fn write_attrs(el: &Element, out: &mut String) {
    let mut seen: Vec<&str> = Vec::with_capacity(el.attrs.len());
    let mut has_xmlns = false;
    for (k, v) in &el.attrs {
        if !is_valid_xml_attr_name(k) || seen.contains(&k.as_str()) {
            continue;
        }
        has_xmlns |= k == "xmlns";
        seen.push(k.as_str());
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        push_xml_escaped(out, v, true);
        out.push('"');
    }
    if !has_xmlns {
        if el.tag == "math" {
            out.push_str(" xmlns=\"http://www.w3.org/1998/Math/MathML\"");
        } else if el.tag == "svg" {
            out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
        }
    }
}

pub fn push_xml_text(out: &mut String, text: &str) {
    push_xml_escaped(out, text, false);
}

pub fn push_xml_attr(out: &mut String, text: &str) {
    push_xml_escaped(out, text, true);
}

fn push_xml_escaped(out: &mut String, text: &str, escape_quote: bool) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' if escape_quote => out.push_str("&quot;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
}

const fn is_valid_xml_char(ch: char) -> bool {
    let c = ch as u32;
    matches!(c, 0x09 | 0x0A | 0x0D | 0x20..=0xD7FF | 0xE000..=0xFFFD | 0x10000..=0x10_FFFF)
}

fn is_valid_xml_attr_name(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}
