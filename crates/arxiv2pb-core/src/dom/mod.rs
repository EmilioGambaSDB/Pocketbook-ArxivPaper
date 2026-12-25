//! Flat, cache-local `u32`-indexed DOM backed by `Vec<NodeId>` child lists.

mod depth;
pub mod node;
pub mod parse;
mod query;
pub mod xml;

pub(crate) use depth::check_html_depth;
pub use node::{Element, Node, NodeId, NodeKind, Ns};
pub use parse::parse_html;
pub use xml::{XmlBuilder, has_visible_xml_text, push_xml_attr, push_xml_text, serialize_node};

#[derive(Debug, Clone)]
pub struct Dom {
    nodes: Vec<Node>,
}

impl Dom {
    pub(crate) fn new() -> Self {
        Self {
            nodes: vec![Node {
                kind: NodeKind::Document,
                parent: None,
                children: Vec::new(),
            }],
        }
    }

    #[must_use]
    pub const fn document(&self) -> NodeId {
        NodeId(0)
    }

    pub(crate) fn alloc(&mut self, kind: NodeKind) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            kind,
            parent: None,
            children: Vec::new(),
        });
        id
    }

    pub(crate) fn alloc_fragment(&mut self) -> NodeId {
        self.alloc(NodeKind::Document)
    }

    /// Creates an HTML element with ergonomic slice/array attributes: `dom.el("a", [("href", "#x")])`.
    pub fn el<K, V>(
        &mut self,
        tag: impl Into<String>,
        attrs: impl IntoIterator<Item = (K, V)>,
    ) -> NodeId
    where
        K: Into<String>,
        V: Into<String>,
    {
        self.alloc(NodeKind::Element(Element {
            tag: tag.into(),
            ns: Ns::Html,
            attrs: attrs
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        }))
    }

    /// Creates an HTML element containing a single text child.
    pub fn el_text<K, V>(
        &mut self,
        tag: impl Into<String>,
        attrs: impl IntoIterator<Item = (K, V)>,
        text: impl Into<String>,
    ) -> NodeId
    where
        K: Into<String>,
        V: Into<String>,
    {
        let id = self.el(tag, attrs);
        let t = self.text(text);
        self.append(id, t);
        id
    }

    pub fn text(&mut self, s: impl Into<String>) -> NodeId {
        self.alloc(NodeKind::Text(s.into()))
    }

    #[must_use]
    pub fn get(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.idx())
    }

    pub fn get_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.idx())
    }

    #[must_use]
    pub fn element(&self, id: NodeId) -> Option<&Element> {
        match &self.get(id)?.kind {
            NodeKind::Element(el) => Some(el),
            _ => None,
        }
    }

    pub fn element_mut(&mut self, id: NodeId) -> Option<&mut Element> {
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
    pub fn children_slice(&self, id: NodeId) -> &[NodeId] {
        self.get(id).map_or(&[], |n| n.children.as_slice())
    }

    #[must_use]
    pub fn children(&self, id: NodeId) -> Vec<NodeId> {
        self.children_slice(id).to_vec()
    }

    #[must_use]
    pub fn siblings_after(&self, id: NodeId) -> Vec<NodeId> {
        let Some(p) = self.parent(id) else {
            return Vec::new();
        };
        let kids = &self.nodes[p.idx()].children;
        kids.iter()
            .position(|&c| c == id)
            .map_or_else(Vec::new, |i| kids[i + 1..].to_vec())
    }

    pub fn remove(&mut self, id: NodeId) {
        if let Some(p) = self.nodes.get_mut(id.idx()).and_then(|n| n.parent.take()) {
            self.nodes[p.idx()].children.retain(|&c| c != id);
        }
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        if parent == child {
            return;
        }
        self.remove(child);
        self.nodes[child.idx()].parent = Some(parent);
        self.nodes[parent.idx()].children.push(child);
    }

    pub fn insert_before(&mut self, sibling: NodeId, node: NodeId) {
        self.insert_relative(sibling, node, 0);
    }

    pub fn insert_after(&mut self, sibling: NodeId, node: NodeId) {
        self.insert_relative(sibling, node, 1);
    }

    fn insert_relative(&mut self, sibling: NodeId, node: NodeId, offset: usize) {
        let Some(parent) = self.parent(sibling) else {
            return;
        };
        if sibling == node {
            return;
        }
        self.remove(node);
        if let Some(pos) = self.nodes[parent.idx()]
            .children
            .iter()
            .position(|&c| c == sibling)
        {
            self.nodes[parent.idx()].children.insert(pos + offset, node);
            self.nodes[node.idx()].parent = Some(parent);
        }
    }

    pub fn replace(&mut self, old: NodeId, new: NodeId) {
        if old == new {
            return;
        }
        let Some(parent) = self.parent(old) else {
            return;
        };
        self.remove(new);
        if let Some(slot) = self.nodes[parent.idx()]
            .children
            .iter_mut()
            .find(|c| **c == old)
        {
            *slot = new;
            self.nodes[old.idx()].parent = None;
            self.nodes[new.idx()].parent = Some(parent);
        }
    }

    pub fn unwrap(&mut self, id: NodeId) {
        let Some(parent) = self.parent(id) else {
            return;
        };
        let kids = std::mem::take(&mut self.nodes[id.idx()].children);
        for &k in &kids {
            self.nodes[k.idx()].parent = Some(parent);
        }
        if let Some(pos) = self.nodes[parent.idx()]
            .children
            .iter()
            .position(|&c| c == id)
        {
            self.nodes[parent.idx()].children.splice(pos..=pos, kids);
        }
        self.nodes[id.idx()].parent = None;
    }

    pub fn reparent_children(&mut self, from: NodeId, to: NodeId) {
        if from == to {
            return;
        }
        let kids = std::mem::take(&mut self.nodes[from.idx()].children);
        for &k in &kids {
            self.nodes[k.idx()].parent = Some(to);
        }
        self.nodes[to.idx()].children.extend(kids);
    }
}
