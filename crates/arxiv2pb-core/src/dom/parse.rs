//! `html5ever::TreeSink` adapter feeding raw HTML bytes into [`Dom`].

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

use html5ever::tendril::{StrTendril, TendrilSink};
use html5ever::tree_builder::{ElemName, ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, LocalName, Namespace, ParseOpts, QualName, ns, parse_document};

use super::{Dom, Element, Node, NodeId, NodeKind, Ns};

/// Parses raw HTML5 bytes into a flat `u32`-indexed [`Dom`].
#[must_use]
pub fn parse_html(bytes: &[u8]) -> Dom {
    parse_document(DomSink::new(), ParseOpts::default())
        .from_utf8()
        .one(bytes)
}

#[derive(Debug)]
struct OwnedName(QualName);

impl ElemName for OwnedName {
    fn ns(&self) -> &Namespace {
        &self.0.ns
    }

    fn local_name(&self) -> &LocalName {
        &self.0.local
    }
}

struct DomSink {
    dom: RefCell<Dom>,
    names: RefCell<Vec<Option<QualName>>>,
    templates: RefCell<HashMap<NodeId, NodeId>>,
    mathml_integration: RefCell<HashSet<NodeId>>,
}

impl DomSink {
    fn new() -> Self {
        Self {
            dom: RefCell::new(Dom::new()),
            names: RefCell::new(vec![None]),
            templates: RefCell::new(HashMap::new()),
            mathml_integration: RefCell::new(HashSet::new()),
        }
    }

    fn alloc(&self, kind: NodeKind, qn: Option<QualName>) -> NodeId {
        let id = self.dom.borrow_mut().alloc(kind);
        self.names.borrow_mut().push(qn);
        id
    }

    fn push_text_to(&self, prev_id: Option<NodeId>, text: &StrTendril) -> bool {
        let Some(prev) = prev_id else {
            return false;
        };
        let mut dom = self.dom.borrow_mut();
        if let Some(Node {
            kind: NodeKind::Text(existing),
            ..
        }) = dom.get_mut(prev)
        {
            existing.push_str(text);
            return true;
        }
        false
    }
}

fn ns_from_html5(n: &Namespace) -> Ns {
    if *n == ns!(html) || *n == ns!() {
        Ns::Html
    } else if *n == ns!(svg) {
        Ns::Svg
    } else if *n == ns!(mathml) {
        Ns::MathMl
    } else {
        Ns::Other
    }
}

fn attr_name(attr: &Attribute) -> String {
    let local = &*attr.name.local;
    if attr.name.ns == ns!(xlink) {
        format!("xlink:{local}")
    } else if attr.name.ns == ns!(xml) {
        format!("xml:{local}")
    } else if attr.name.ns == ns!(xmlns) && local != "xmlns" {
        format!("xmlns:{local}")
    } else {
        local.to_owned()
    }
}

impl TreeSink for DomSink {
    type Handle = NodeId;
    type Output = Dom;
    type ElemName<'a>
        = OwnedName
    where
        Self: 'a;

    fn finish(self) -> Dom {
        self.dom.into_inner()
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn set_quirks_mode(&self, _mode: QuirksMode) {}
    fn append_doctype_to_document(&self, _: StrTendril, _: StrTendril, _: StrTendril) {}

    fn get_document(&self) -> NodeId {
        NodeId(0)
    }

    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }

    fn elem_name<'a>(&'a self, target: &'a NodeId) -> OwnedName {
        let qn = self
            .names
            .borrow()
            .get(target.idx())
            .and_then(Clone::clone)
            .unwrap_or_else(|| QualName::new(None, ns!(), LocalName::from("")));
        OwnedName(qn)
    }

    fn create_element(&self, name: QualName, attrs: Vec<Attribute>, flags: ElementFlags) -> NodeId {
        let el = Element {
            tag: (*name.local).to_owned(),
            ns: ns_from_html5(&name.ns),
            attrs: attrs
                .into_iter()
                .map(|a| (attr_name(&a), a.value.to_string()))
                .collect(),
        };
        let id = self.alloc(NodeKind::Element(el), Some(name));
        if flags.template {
            let tpl = self.alloc(NodeKind::Document, None);
            self.templates.borrow_mut().insert(id, tpl);
        }
        if flags.mathml_annotation_xml_integration_point {
            self.mathml_integration.borrow_mut().insert(id);
        }
        id
    }

    fn create_comment(&self, _: StrTendril) -> NodeId {
        self.alloc(NodeKind::Comment, None)
    }

    fn create_pi(&self, _: StrTendril, _: StrTendril) -> NodeId {
        self.alloc(NodeKind::Comment, None)
    }

    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        match child {
            NodeOrText::AppendNode(id) => self.dom.borrow_mut().append(*parent, id),
            NodeOrText::AppendText(text) => {
                let last = self
                    .dom
                    .borrow()
                    .get(*parent)
                    .and_then(|n| n.children.last().copied());
                if !self.push_text_to(last, &text) {
                    let id = self.alloc(NodeKind::Text(text.to_string()), None);
                    self.dom.borrow_mut().append(*parent, id);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        if self.dom.borrow().parent(*element).is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        if let Some(&id) = self.templates.borrow().get(target) {
            return id;
        }
        let tpl = self.alloc(NodeKind::Document, None);
        self.templates.borrow_mut().insert(*target, tpl);
        tpl
    }

    fn append_before_sibling(&self, sibling: &NodeId, new_node: NodeOrText<NodeId>) {
        match new_node {
            NodeOrText::AppendNode(id) => self.dom.borrow_mut().insert_before(*sibling, id),
            NodeOrText::AppendText(text) => {
                let prev = {
                    let dom = self.dom.borrow();
                    dom.parent(*sibling).and_then(|p| {
                        let kids = &dom.get(p)?.children;
                        let pos = kids.iter().rposition(|&c| c == *sibling)?;
                        pos.checked_sub(1).map(|i| kids[i])
                    })
                };
                if !self.push_text_to(prev, &text) {
                    let id = self.alloc(NodeKind::Text(text.to_string()), None);
                    self.dom.borrow_mut().insert_before(*sibling, id);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &NodeId, attrs: Vec<Attribute>) {
        let mut dom = self.dom.borrow_mut();
        if let Some(el) = dom.element_mut(*target) {
            for a in attrs {
                let k = attr_name(&a);
                if el.attr(&k).is_none() {
                    el.attrs.push((k, a.value.to_string()));
                }
            }
        }
    }

    fn remove_from_parent(&self, target: &NodeId) {
        self.dom.borrow_mut().remove(*target);
    }

    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.dom.borrow_mut().reparent_children(*node, *new_parent);
    }

    fn is_mathml_annotation_xml_integration_point(&self, handle: &NodeId) -> bool {
        self.mathml_integration.borrow().contains(handle)
    }
}
