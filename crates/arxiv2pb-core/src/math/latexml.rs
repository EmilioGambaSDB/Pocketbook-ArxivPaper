//! Normalization of LaTeXML Presentation MathML before feeding into `mathra`.

use std::fmt::Write as _;

use roxmltree::{Document, Node, ParsingOptions};

use crate::dom::{push_xml_attr, push_xml_text};

enum MathFrame<'a, 'input> {
    Enter {
        node: Node<'a, 'input>,
        is_root: bool,
    },
    Close(&'a str),
}

/// Normalizes a LaTeXML `<math>` XML fragment into clean Presentation MathML iteratively.
#[must_use]
pub fn normalize_latexml_mathml(raw_mml: &str) -> String {
    let opts = ParsingOptions {
        allow_dtd: false,
        nodes_limit: 50_000,
    };
    let Ok(doc) = Document::parse_with_options(raw_mml, opts) else {
        return String::new();
    };
    let mut out = String::with_capacity(raw_mml.len());
    let mut stack = vec![MathFrame::Enter {
        node: doc.root_element(),
        is_root: true,
    }];
    while let Some(frame) = stack.pop() {
        match frame {
            MathFrame::Close(tag) => {
                let _ = write!(out, "</{tag}>");
            }
            MathFrame::Enter { node, is_root } => {
                visit_math_node(node, is_root, &mut out, &mut stack);
            }
        }
    }
    out
}

fn write_math_attrs(node: Node<'_, '_>, is_root: bool, tag: &str, out: &mut String) {
    if is_root && tag == "math" {
        out.push_str(r#" xmlns="http://www.w3.org/1998/Math/MathML""#);
    }
    for attr in node.attributes() {
        let name = attr.name();
        if attr.namespace().is_some()
            || matches!(
                name,
                "id" | "class" | "alttext" | "xref" | "encoding" | "xmlns"
            )
            || name.starts_with("altimg")
            || name.starts_with("data-")
        {
            continue;
        }
        out.push(' ');
        out.push_str(name);
        out.push_str("=\"");
        push_xml_attr(out, attr.value());
        out.push('"');
    }
}

fn visit_math_node<'a, 'input>(
    node: Node<'a, 'input>,
    is_root: bool,
    out: &mut String,
    stack: &mut Vec<MathFrame<'a, 'input>>,
) {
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
            stack.push(MathFrame::Enter {
                node: pres,
                is_root,
            });
        }
        return;
    }

    let _ = write!(out, "<{tag}");
    write_math_attrs(node, is_root, tag, out);
    let has_child_elem = node.children().any(|c| c.is_element());
    let has_text = node
        .children()
        .any(|c| c.is_text() && c.text().is_some_and(|t| !t.is_empty()));
    if !has_child_elem && !has_text {
        out.push_str("/>");
        return;
    }
    out.push('>');
    if !has_child_elem {
        for child in node.children().filter(Node::is_text) {
            if let Some(t) = child.text() {
                push_xml_text(out, t);
            }
        }
        let _ = write!(out, "</{tag}>");
        return;
    }
    stack.push(MathFrame::Close(tag));
    let kids: Vec<_> = node.children().collect();
    for child in kids.into_iter().rev() {
        if child.is_element() {
            stack.push(MathFrame::Enter {
                node: child,
                is_root: false,
            });
        }
    }
}

/// Cleans LaTeXML-specific `\displaystyle` / `\textstyle` quirks in `alttext` LaTeX fallback strings.
#[must_use]
pub fn normalize_latexml_tex(raw_tex: &str) -> String {
    let mut out = raw_tex.to_owned();
    for kw in ["\\displaystyle", "\\textstyle"] {
        out = strip_style_cmd(&out, kw);
    }
    out.trim().to_owned()
}

fn strip_style_cmd(s: &str, cmd: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    let bytes = s.as_bytes();
    while i < bytes.len() {
        if s[i..].starts_with(cmd) {
            let prev_bs = i > 0 && bytes[i - 1] == b'\\';
            let after = &s[i + cmd.len()..];
            let boundary_ok = after.starts_with(' ') || after.starts_with('{');
            if !prev_bs && boundary_ok {
                i += cmd.len() + usize::from(after.starts_with(' '));
                continue;
            }
        }
        let ch = s[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}
