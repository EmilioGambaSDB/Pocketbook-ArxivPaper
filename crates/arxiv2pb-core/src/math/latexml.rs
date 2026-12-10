//! Normalization of LaTeXML Presentation MathML before feeding into `mathra`.

use std::fmt::Write as _;

use roxmltree::{Document, Node};

/// Normalizes a LaTeXML `<math>` XML fragment into clean Presentation MathML:
/// - strips `<annotation>` and `<annotation-xml>` children,
/// - unwraps `<semantics>` to its first non-annotation element child,
/// - drops LaTeXML viewer metadata attributes (`id`, `class`, `alttext`, `altimg*`, `xref`, `data-*`).
#[must_use]
pub fn normalize_latexml_mathml(raw_mml: &str) -> String {
    let Ok(doc) = Document::parse(raw_mml) else {
        return raw_mml.to_owned();
    };
    let mut out = String::with_capacity(raw_mml.len());
    write_node(doc.root_element(), &mut out, true);
    out
}

fn write_node(node: Node<'_, '_>, out: &mut String, is_root: bool) {
    if !node.is_element() {
        return;
    }
    let tag = node.tag_name().name();
    if matches!(tag, "annotation" | "annotation-xml") {
        return;
    }
    if tag == "semantics" {
        if let Some(pres) = node.children().find(|c| {
            c.is_element() && !matches!(c.tag_name().name(), "annotation" | "annotation-xml")
        }) {
            write_node(pres, out, is_root);
        }
        return;
    }

    let _ = write!(out, "<{tag}");
    if is_root && tag == "math" {
        out.push_str(r#" xmlns="http://www.w3.org/1998/Math/MathML""#);
    }
    for attr in node.attributes() {
        let name = attr.name();
        if matches!(
            name,
            "id" | "class" | "alttext" | "xref" | "encoding" | "xmlns"
        ) || name.starts_with("altimg")
            || name.starts_with("data-")
        {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        push_xml_escaped(attr.value(), out);
        out.push('"');
    }

    let has_child_elem = node.children().any(|c| c.is_element());
    let text_content = if has_child_elem {
        None
    } else {
        node.text().filter(|t| !t.is_empty())
    };

    if !has_child_elem && text_content.is_none() {
        out.push_str("/>");
        return;
    }

    out.push('>');
    if let Some(txt) = text_content {
        push_xml_escaped(txt, out);
    } else {
        for child in node.children() {
            if child.is_element() {
                write_node(child, out, false);
            } else if child.is_text() {
                if let Some(t) = child.text() {
                    if !t.trim().is_empty() {
                        push_xml_escaped(t, out);
                    }
                }
            }
        }
    }
    let _ = write!(out, "</{tag}>");
}

fn push_xml_escaped(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

/// Cleans LaTeXML-specific `\mathrm` / wrapper quirks in `alttext` LaTeX fallback strings.
#[must_use]
pub fn normalize_latexml_tex(raw_tex: &str) -> String {
    raw_tex
        .replace("\\displaystyle ", "")
        .replace("\\textstyle ", "")
        .trim()
        .to_owned()
}
