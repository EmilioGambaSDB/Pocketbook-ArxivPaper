//! Strict XML 1.0 / XHTML 5 serializer for [`Dom`] subtrees and compact [`XmlBuilder`].

use super::{Dom, Element, NodeId, NodeKind, Ns};

enum Frame<'a> {
    Enter {
        id: NodeId,
        in_math: bool,
        in_svg: bool,
    },
    Close(&'a str),
}

/// Serializes `node_id` and its descendants iteratively as valid XML-escaped XHTML 5.
pub fn serialize_node(
    dom: &Dom,
    node_id: NodeId,
    out: &mut String,
    has_mathml: &mut bool,
    has_svg: &mut bool,
) {
    let mut stack = vec![Frame::Enter {
        id: node_id,
        in_math: false,
        in_svg: false,
    }];
    while let Some(frame) = stack.pop() {
        match frame {
            Frame::Close(tag) => {
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            Frame::Enter {
                id,
                in_math,
                in_svg,
            } => {
                let Some(node) = dom.get(id) else {
                    continue;
                };
                match &node.kind {
                    NodeKind::Document => {
                        push_children(&mut stack, &node.children, in_math, in_svg);
                    }
                    NodeKind::Comment => {}
                    NodeKind::Text(text) => push_xml_text(out, text),
                    NodeKind::Element(el) => {
                        let (next_m, next_s) =
                            open_element(el, &node.children, in_math, in_svg, out, &mut stack);
                        *has_mathml |= next_m && el.ns == Ns::MathMl && el.tag == "math";
                        *has_svg |= next_s && el.ns == Ns::Svg && el.tag == "svg";
                    }
                }
            }
        }
    }
}

fn push_children(stack: &mut Vec<Frame<'_>>, children: &[NodeId], in_math: bool, in_svg: bool) {
    for &child in children.iter().rev() {
        stack.push(Frame::Enter {
            id: child,
            in_math,
            in_svg,
        });
    }
}

fn open_element<'a>(
    el: &'a Element,
    children: &[NodeId],
    in_math: bool,
    in_svg: bool,
    out: &mut String,
    stack: &mut Vec<Frame<'a>>,
) -> (bool, bool) {
    let tag = el.tag.as_str();
    if !is_valid_xml_name(tag) {
        push_children(stack, children, in_math, in_svg);
        return (in_math, in_svg);
    }
    let is_math_root = el.ns == Ns::MathMl && tag == "math";
    let is_svg_root = el.ns == Ns::Svg && tag == "svg";
    let (next_m, next_s) = if is_math_root {
        (true, false)
    } else if is_svg_root {
        (false, true)
    } else {
        (in_math, in_svg)
    };

    out.push('<');
    out.push_str(tag);
    write_attrs(el, is_math_root && !in_math, is_svg_root && !in_svg, out);

    let is_void = el.ns == Ns::Html
        && matches!(
            tag,
            "area" | "base" | "br" | "col" | "hr" | "img" | "link" | "meta" | "wbr"
        );
    if is_void || (children.is_empty() && matches!(el.ns, Ns::Svg | Ns::MathMl)) {
        out.push_str("/>");
        return (next_m, next_s);
    }

    out.push('>');
    stack.push(Frame::Close(tag));
    push_children(stack, children, next_m, next_s);
    (next_m, next_s)
}

fn write_attrs(el: &Element, emit_math_ns: bool, emit_svg_ns: bool, out: &mut String) {
    let mut seen: Vec<&str> = Vec::with_capacity(el.attrs.len());
    for (k, v) in &el.attrs {
        if k == "xmlns" || !is_valid_xml_name(k) || seen.contains(&k.as_str()) {
            continue;
        }
        seen.push(k.as_str());
        out.push(' ');
        out.push_str(k);
        out.push_str("=\"");
        push_xml_escaped(out, v, true);
        out.push('"');
    }
    if emit_math_ns {
        out.push_str(" xmlns=\"http://www.w3.org/1998/Math/MathML\"");
    } else if emit_svg_ns {
        out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
    }
}

/// Panic-free, strict XML 1.0 builder that escapes `&`, `<`, `>`, `"` and strips illegal XML chars.
pub struct XmlBuilder {
    buf: String,
}

impl XmlBuilder {
    #[must_use]
    pub fn with_capacity(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
        }
    }

    pub fn raw(&mut self, s: &str) -> &mut Self {
        self.buf.push_str(s);
        self
    }

    pub fn open(&mut self, tag: &str, attrs: &[(&str, &str)]) -> &mut Self {
        self.write_start(tag, attrs);
        self.buf.push('>');
        self
    }

    pub fn empty(&mut self, tag: &str, attrs: &[(&str, &str)]) -> &mut Self {
        self.write_start(tag, attrs);
        self.buf.push_str("/>");
        self
    }

    pub fn text(&mut self, text: &str) -> &mut Self {
        push_xml_text(&mut self.buf, text);
        self
    }

    pub fn close(&mut self, tag: &str) -> &mut Self {
        self.buf.push_str("</");
        self.buf.push_str(tag);
        self.buf.push('>');
        self
    }

    pub fn elem(&mut self, tag: &str, attrs: &[(&str, &str)], text: &str) -> &mut Self {
        self.open(tag, attrs).text(text).close(tag)
    }

    #[must_use]
    pub fn into_string(self) -> String {
        self.buf
    }

    fn write_start(&mut self, tag: &str, attrs: &[(&str, &str)]) {
        self.buf.push('<');
        self.buf.push_str(tag);
        for &(k, v) in attrs {
            self.buf.push(' ');
            self.buf.push_str(k);
            self.buf.push_str("=\"");
            push_xml_attr(&mut self.buf, v);
            self.buf.push('"');
        }
    }
}

pub fn push_xml_text(out: &mut String, text: &str) {
    push_xml_escaped(out, text, false);
}

pub fn push_xml_attr(out: &mut String, text: &str) {
    push_xml_escaped(out, text, true);
}

/// Returns `true` if `s` contains at least one non-whitespace valid XML 1.0 character.
#[must_use]
pub fn has_visible_xml_text(s: &str) -> bool {
    s.chars()
        .any(|c| is_valid_xml_char(c) && !c.is_whitespace())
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

fn is_valid_xml_name(name: &str) -> bool {
    let is_start = |c: char| c.is_ascii_alphabetic() || c == '_';
    let is_part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    match name.split_once(':') {
        None => {
            let mut chars = name.chars();
            chars.next().is_some_and(is_start) && chars.all(is_part)
        }
        Some((prefix, local)) => {
            let mut p = prefix.chars();
            let mut l = local.chars();
            p.next().is_some_and(is_start)
                && p.all(is_part)
                && l.next().is_some_and(is_start)
                && l.all(is_part)
        }
    }
}
