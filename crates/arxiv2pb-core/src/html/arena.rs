//! Compact `u32`-indexed DOM arena backed by `html5ever::tree_builder::TreeSink`.

use std::borrow::Cow;
use std::cell::RefCell;

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, ns, parse_document};

/// Compact 32-bit node handle inside an [`Arena`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct NodeId(pub(crate) u32);

impl NodeId {
    #[inline]
    #[must_use]
    pub(crate) const fn index(self) -> usize {
        self.0 as usize
    }
}

/// Element XML namespace tracked during HTML parsing and XHTML serialization.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ns {
    Html,
    MathMl,
    Svg,
    Other,
}

impl Ns {
    fn from_html5(ns_val: &Namespace) -> Self {
        if *ns_val == ns!(html) {
            Self::Html
        } else if *ns_val == ns!(mathml) {
            Self::MathMl
        } else if *ns_val == ns!(svg) {
            Self::Svg
        } else {
            Self::Other
        }
    }
}

/// Key-value attribute stored on an element node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Attr {
    pub name: String,
    pub value: String,
}

/// Payload for an element node.
#[derive(Debug, Clone)]
pub struct ElementData {
    pub tag: String,
    pub ns: Ns,
    pub attrs: Vec<Attr>,
    pub(crate) template_contents: Option<NodeId>,
    pub(crate) mathml_annotation_xml_integration_point: bool,
}

impl ElementData {
    #[must_use]
    pub fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|a| a.name == name)
            .map(|a| a.value.as_str())
    }

    pub fn set_attr(&mut self, name: impl Into<String>, value: impl Into<String>) {
        let name = name.into();
        let value = value.into();
        if let Some(existing) = self.attrs.iter_mut().find(|a| a.name == name) {
            existing.value = value;
        } else {
            self.attrs.push(Attr { name, value });
        }
    }

    pub fn remove_attr(&mut self, name: &str) -> Option<String> {
        let pos = self.attrs.iter().position(|a| a.name == name)?;
        Some(self.attrs.remove(pos).value)
    }

    #[must_use]
    pub fn has_class(&self, cls: &str) -> bool {
        self.attr("class")
            .is_some_and(|c| c.split_ascii_whitespace().any(|tok| tok == cls))
    }

    #[must_use]
    pub fn has_class_prefix(&self, prefix: &str) -> bool {
        self.attr("class").is_some_and(|c| {
            c.split_ascii_whitespace()
                .any(|tok| tok.starts_with(prefix))
        })
    }
}

/// Node payload inside [`Arena`].
#[derive(Debug, Clone)]
pub enum NodeKind {
    Document,
    Element(ElementData),
    Text(String),
    Comment,
}

/// Flat arena node with doubly-linked child/sibling indices (`u32`).
#[derive(Debug, Clone)]
pub struct Node {
    pub kind: NodeKind,
    pub parent: Option<NodeId>,
    pub first_child: Option<NodeId>,
    pub last_child: Option<NodeId>,
    pub prev_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
}

/// Flat, cache-local DOM arena indexed by [`NodeId`].
#[derive(Debug, Clone)]
pub struct Arena {
    nodes: Vec<Node>,
}

impl Arena {
    fn new() -> Self {
        Self {
            nodes: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                first_child: None,
                last_child: None,
                prev_sibling: None,
                next_sibling: None,
            }],
        }
    }

    #[must_use]
    pub const fn document(&self) -> NodeId {
        NodeId(0)
    }

    #[inline]
    #[must_use]
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    #[inline]
    #[must_use]
    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index())
    }

    #[must_use]
    pub fn element(&self, id: NodeId) -> Option<&ElementData> {
        match &self.get(id)?.kind {
            NodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    #[must_use]
    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut ElementData> {
        match &mut self.get_mut(id)?.kind {
            NodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    #[must_use]
    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.get(id).and_then(|n| n.parent)
    }

    #[must_use]
    pub fn first_child(&self, id: NodeId) -> Option<NodeId> {
        self.get(id).and_then(|n| n.first_child)
    }

    #[must_use]
    pub fn last_child(&self, id: NodeId) -> Option<NodeId> {
        self.get(id).and_then(|n| n.last_child)
    }

    #[must_use]
    pub fn prev_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.get(id).and_then(|n| n.prev_sibling)
    }

    #[must_use]
    pub fn next_sibling(&self, id: NodeId) -> Option<NodeId> {
        self.get(id).and_then(|n| n.next_sibling)
    }

    #[must_use]
    pub fn children(&self, parent: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut cur = self.first_child(parent);
        while let Some(id) = cur {
            out.push(id);
            cur = self.next_sibling(id);
        }
        out
    }

    #[must_use]
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            out.push(id);
            // Push children in reverse so pop order is document order.
            let mut cur = self.last_child(id);
            while let Some(child) = cur {
                stack.push(child);
                cur = self.prev_sibling(child);
            }
        }
        out
    }

    pub fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let idx = u32::try_from(self.nodes.len()).unwrap_or(u32::MAX);
        self.nodes.push(Node {
            kind,
            parent: None,
            first_child: None,
            last_child: None,
            prev_sibling: None,
            next_sibling: None,
        });
        NodeId(idx)
    }

    pub fn new_element(&mut self, tag: impl Into<String>, ns: Ns, attrs: Vec<Attr>) -> NodeId {
        self.alloc(NodeKind::Element(ElementData {
            tag: tag.into(),
            ns,
            attrs,
            template_contents: None,
            mathml_annotation_xml_integration_point: false,
        }))
    }

    pub fn new_text(&mut self, text: impl Into<String>) -> NodeId {
        self.alloc(NodeKind::Text(text.into()))
    }

    pub fn remove_from_parent(&mut self, target: NodeId) {
        let Some(node) = self.get(target) else {
            return;
        };
        let Some(parent) = node.parent else {
            return;
        };
        let prev = node.prev_sibling;
        let next = node.next_sibling;

        if let Some(p) = prev {
            if let Some(pn) = self.get_mut(p) {
                pn.next_sibling = next;
            }
        } else if let Some(par) = self.get_mut(parent) {
            par.first_child = next;
        }

        if let Some(n) = next {
            if let Some(nn) = self.get_mut(n) {
                nn.prev_sibling = prev;
            }
        } else if let Some(par) = self.get_mut(parent) {
            par.last_child = prev;
        }

        if let Some(tn) = self.get_mut(target) {
            tn.parent = None;
            tn.prev_sibling = None;
            tn.next_sibling = None;
        }
    }

    pub fn append_child(&mut self, parent: NodeId, child: NodeId) {
        if parent == child {
            return;
        }
        self.remove_from_parent(child);
        let old_last = self.last_child(parent);

        if let Some(last) = old_last {
            if let Some(ln) = self.get_mut(last) {
                ln.next_sibling = Some(child);
            }
        } else if let Some(par) = self.get_mut(parent) {
            par.first_child = Some(child);
        }

        if let Some(par) = self.get_mut(parent) {
            par.last_child = Some(child);
        }
        if let Some(cn) = self.get_mut(child) {
            cn.parent = Some(parent);
            cn.prev_sibling = old_last;
            cn.next_sibling = None;
        }
    }

    pub fn insert_before(&mut self, sibling: NodeId, new_node: NodeId) {
        if sibling == new_node {
            return;
        }
        let Some(parent) = self.parent(sibling) else {
            return;
        };
        self.remove_from_parent(new_node);
        let old_prev = self.prev_sibling(sibling);

        if let Some(prev) = old_prev {
            if let Some(pn) = self.get_mut(prev) {
                pn.next_sibling = Some(new_node);
            }
        } else if let Some(par) = self.get_mut(parent) {
            par.first_child = Some(new_node);
        }

        if let Some(sn) = self.get_mut(sibling) {
            sn.prev_sibling = Some(new_node);
        }
        if let Some(nn) = self.get_mut(new_node) {
            nn.parent = Some(parent);
            nn.prev_sibling = old_prev;
            nn.next_sibling = Some(sibling);
        }
    }

    pub fn insert_after(&mut self, sibling: NodeId, new_node: NodeId) {
        if sibling == new_node {
            return;
        }
        let Some(parent) = self.parent(sibling) else {
            return;
        };
        self.remove_from_parent(new_node);
        let old_next = self.next_sibling(sibling);

        if let Some(next) = old_next {
            if let Some(nn) = self.get_mut(next) {
                nn.prev_sibling = Some(new_node);
            }
        } else if let Some(par) = self.get_mut(parent) {
            par.last_child = Some(new_node);
        }

        if let Some(sn) = self.get_mut(sibling) {
            sn.next_sibling = Some(new_node);
        }
        if let Some(nn) = self.get_mut(new_node) {
            nn.parent = Some(parent);
            nn.prev_sibling = Some(sibling);
            nn.next_sibling = old_next;
        }
    }

    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        if from == to {
            return;
        }
        while let Some(child) = self.first_child(from) {
            self.append_child(to, child);
        }
    }

    pub fn unwrap_node(&mut self, target: NodeId) {
        if self.parent(target).is_none() {
            return;
        }
        while let Some(child) = self.first_child(target) {
            self.insert_before(target, child);
        }
        self.remove_from_parent(target);
    }

    pub fn replace_with(&mut self, old: NodeId, new_node: NodeId) {
        if old == new_node {
            return;
        }
        self.insert_before(old, new_node);
        self.remove_from_parent(old);
    }

    /// Collects concatenated text content under `root`.
    #[must_use]
    pub fn text_content(&self, root: NodeId) -> String {
        let mut out = String::new();
        for id in self.descendants(root) {
            if let Some(Node {
                kind: NodeKind::Text(t),
                ..
            }) = self.get(id)
            {
                out.push_str(t);
            }
        }
        out
    }

    /// Counts non-whitespace characters under `root` without allocating the full text string.
    #[must_use]
    pub fn text_char_count(&self, root: NodeId) -> usize {
        let mut count = 0usize;
        let mut prev_space = true;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.get(id) {
                if let NodeKind::Text(t) = &node.kind {
                    for ch in t.chars() {
                        if ch.is_whitespace() {
                            if !prev_space {
                                count += 1;
                                prev_space = true;
                            }
                        } else {
                            count += 1;
                            prev_space = false;
                        }
                    }
                }
                let mut cur = node.last_child;
                while let Some(child) = cur {
                    stack.push(child);
                    cur = self.prev_sibling(child);
                }
            }
        }
        count
    }

    /// Returns true if `node` has any ancestor (strictly above it) matching `pred`.
    #[must_use]
    pub fn has_ancestor<F>(&self, mut node: NodeId, mut pred: F) -> bool
    where
        F: FnMut(&ElementData) -> bool,
    {
        while let Some(parent) = self.parent(node) {
            if let Some(el) = self.element(parent)
                && pred(el)
            {
                return true;
            }
            node = parent;
        }
        false
    }

    /// Returns true if `node` has any descendant element or non-whitespace text.
    #[must_use]
    pub fn has_meaningful_content(&self, node: NodeId) -> bool {
        let mut cur = self.first_child(node);
        while let Some(child) = cur {
            if let Some(n) = self.get(child) {
                match &n.kind {
                    NodeKind::Element(_) => return true,
                    NodeKind::Text(t) if !t.trim().is_empty() => return true,
                    _ => {}
                }
            }
            cur = self.next_sibling(child);
        }
        false
    }

    /// Serializes a single subtree as well-formed XML (used for extracting `<math>` and `<svg>`).
    #[must_use]
    pub fn serialize_subtree_xml(&self, root: NodeId) -> String {
        let mut out = String::new();
        let mut has_mathml = false;
        let mut has_svg = false;
        serialize_node(self, root, &mut out, &mut has_mathml, &mut has_svg);
        out
    }
}

/// Parses raw HTML bytes into a flat `u32`-indexed [`Arena`] via `html5ever`.
#[must_use]
pub fn parse_html(bytes: &[u8]) -> Arena {
    let sink = ArenaSink::new();
    parse_document(sink, ParseOpts::default())
        .from_utf8()
        .one(bytes)
}

#[derive(Debug)]
struct OwnedElemName(QualName);

impl ElemName for OwnedElemName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

struct ArenaSink {
    arena: RefCell<Arena>,
    qual_names: RefCell<Vec<Option<QualName>>>,
}

impl ArenaSink {
    fn new() -> Self {
        Self {
            arena: RefCell::new(Arena::new()),
            qual_names: RefCell::new(vec![None]),
        }
    }

    fn alloc_with_qn(&self, kind: NodeKind, qn: Option<QualName>) -> NodeId {
        let id = self.arena.borrow_mut().alloc(kind);
        self.qual_names.borrow_mut().push(qn);
        id
    }
}

fn format_attr_name(attr: &Attribute) -> String {
    if attr.name.ns == ns!(xlink) {
        format!("xlink:{}", &*attr.name.local)
    } else if attr.name.ns == ns!(xml) {
        format!("xml:{}", &*attr.name.local)
    } else if attr.name.ns == ns!(xmlns) {
        if &*attr.name.local == "xmlns" {
            "xmlns".to_owned()
        } else {
            format!("xmlns:{}", &*attr.name.local)
        }
    } else {
        (*attr.name.local).to_owned()
    }
}

impl TreeSink for ArenaSink {
    type Handle = NodeId;
    type Output = Arena;
    type ElemName<'a>
        = OwnedElemName
    where
        Self: 'a;

    fn finish(self) -> Self::Output {
        self.arena.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        NodeId(0)
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        let qn = self
            .qual_names
            .borrow()
            .get(target.index())
            .and_then(Clone::clone)
            .unwrap_or_else(|| QualName::new(None, ns!(), LocalName::from("")));
        OwnedElemName(qn)
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        flags: ElementFlags,
    ) -> Self::Handle {
        let elem_ns = Ns::from_html5(&name.ns);
        let tag = (*name.local).to_owned();
        let converted_attrs: Vec<Attr> = attrs
            .into_iter()
            .map(|a| Attr {
                name: format_attr_name(&a),
                value: a.value.to_string(),
            })
            .collect();
        let template_contents = if flags.template {
            Some(self.alloc_with_qn(NodeKind::Document, None))
        } else {
            None
        };
        let data = ElementData {
            tag,
            ns: elem_ns,
            attrs: converted_attrs,
            template_contents,
            mathml_annotation_xml_integration_point: flags.mathml_annotation_xml_integration_point,
        };
        self.alloc_with_qn(NodeKind::Element(data), Some(name))
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.alloc_with_qn(NodeKind::Comment, None)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.alloc_with_qn(NodeKind::Comment, None)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(id) => {
                self.arena.borrow_mut().append_child(*parent, id);
            }
            NodeOrText::AppendText(text) => {
                let mut arena = self.arena.borrow_mut();
                if let Some(last) = arena.last_child(*parent)
                    && let Some(Node {
                        kind: NodeKind::Text(existing),
                        ..
                    }) = arena.get_mut(last)
                {
                    existing.push_str(&text);
                    return;
                }
                drop(arena);
                let id = self.alloc_with_qn(NodeKind::Text(text.to_string()), None);
                self.arena.borrow_mut().append_child(*parent, id);
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self.arena.borrow().parent(*element).is_some();
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        self.arena
            .borrow()
            .element(*target)
            .and_then(|e| e.template_contents)
            .unwrap_or(NodeId(0))
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        match new_node {
            NodeOrText::AppendNode(id) => {
                self.arena.borrow_mut().insert_before(*sibling, id);
            }
            NodeOrText::AppendText(text) => {
                let mut arena = self.arena.borrow_mut();
                if let Some(prev) = arena.prev_sibling(*sibling)
                    && let Some(Node {
                        kind: NodeKind::Text(existing),
                        ..
                    }) = arena.get_mut(prev)
                {
                    existing.push_str(&text);
                    return;
                }
                drop(arena);
                let id = self.alloc_with_qn(NodeKind::Text(text.to_string()), None);
                self.arena.borrow_mut().insert_before(*sibling, id);
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut arena = self.arena.borrow_mut();
        if let Some(el) = arena.element_mut(*target) {
            for attr in attrs {
                let name = format_attr_name(&attr);
                if el.attr(&name).is_none() {
                    el.attrs.push(Attr {
                        name,
                        value: attr.value.to_string(),
                    });
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        self.arena.borrow_mut().remove_from_parent(*target);
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        self.arena
            .borrow_mut()
            .reparent_children(*node, *new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &Self::Handle) -> bool {
        self.arena
            .borrow()
            .element(*handle)
            .is_some_and(|e| e.mathml_annotation_xml_integration_point)
    }
}

/// Serializes `node` and its descendants as strict XML-escaped XHTML 5.
pub(crate) fn serialize_node(
    arena: &Arena,
    node_id: NodeId,
    out: &mut String,
    has_mathml: &mut bool,
    has_svg: &mut bool,
) {
    let Some(node) = arena.get(node_id) else {
        return;
    };
    match &node.kind {
        NodeKind::Document => {
            let mut cur = node.first_child;
            while let Some(child) = cur {
                serialize_node(arena, child, out, has_mathml, has_svg);
                cur = arena.next_sibling(child);
            }
        }
        NodeKind::Comment => {}
        NodeKind::Text(text) => {
            push_xml_text(out, text);
        }
        NodeKind::Element(el) => {
            let tag = &el.tag;
            if tag == "math" {
                *has_mathml = true;
            } else if tag == "svg" {
                *has_svg = true;
            }

            out.push('<');
            out.push_str(tag);

            let mut seen_names: Vec<&str> = Vec::with_capacity(el.attrs.len() + 1);
            let mut has_xmlns = false;
            for attr in &el.attrs {
                if !is_valid_xml_attr_name(&attr.name) || seen_names.contains(&attr.name.as_str()) {
                    continue;
                }
                if attr.name == "xmlns" {
                    has_xmlns = true;
                }
                seen_names.push(attr.name.as_str());
                out.push(' ');
                out.push_str(&attr.name);
                out.push_str("=\"");
                push_xml_attr(out, &attr.value);
                out.push('"');
            }
            if !has_xmlns {
                if tag == "math" {
                    out.push_str(" xmlns=\"http://www.w3.org/1998/Math/MathML\"");
                } else if tag == "svg" {
                    out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
                }
            }

            let is_void = el.ns == Ns::Html
                && matches!(
                    tag.as_str(),
                    "area" | "base" | "br" | "col" | "hr" | "img" | "link" | "meta" | "wbr"
                );
            if is_void {
                out.push_str("/>");
                return;
            }

            if node.first_child.is_none() && (el.ns == Ns::Svg || el.ns == Ns::MathMl) {
                out.push_str("/>");
                return;
            }

            out.push('>');
            let mut cur = node.first_child;
            while let Some(child) = cur {
                serialize_node(arena, child, out, has_mathml, has_svg);
                cur = arena.next_sibling(child);
            }
            out.push_str("</");
            out.push_str(tag);
            out.push('>');
        }
    }
}

pub(crate) fn push_xml_text(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            c if is_valid_xml_char(c) => out.push(c),
            _ => {}
        }
    }
}

pub(crate) fn push_xml_attr(out: &mut String, text: &str) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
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
    if !(first.is_ascii_alphabetic() || first == '_') {
        return false;
    }
    chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ':'))
}
