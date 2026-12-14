//! Read-only traversal, text extraction, and subtree serialization helpers on [`Dom`].

use super::{Dom, Element, Node, NodeId, NodeKind, serialize_node};

impl Dom {
    /// Pre-order traversal snapshot (including `root`).
    #[must_use]
    pub fn descendants(&self, root: NodeId) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            out.push(id);
            if let Some(node) = self.get(id) {
                stack.extend(node.children.iter().rev().copied());
            }
        }
        out
    }

    #[must_use]
    pub fn has_ancestor(&self, id: NodeId, mut pred: impl FnMut(&Element) -> bool) -> bool {
        let mut cur = self.parent(id);
        while let Some(anc) = cur {
            if self.element(anc).is_some_and(&mut pred) {
                return true;
            }
            cur = self.parent(anc);
        }
        false
    }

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

    #[must_use]
    pub fn text_char_count(&self, root: NodeId) -> usize {
        self.descendants(root)
            .into_iter()
            .filter_map(|id| match &self.get(id)?.kind {
                NodeKind::Text(t) => Some(t.chars().filter(|c| !c.is_whitespace()).count()),
                _ => None,
            })
            .sum()
    }

    #[must_use]
    pub fn has_meaningful_content(&self, root: NodeId) -> bool {
        self.descendants(root)
            .into_iter()
            .skip(1)
            .any(|id| match self.get(id).map(|n| &n.kind) {
                Some(NodeKind::Text(t)) => !t.trim().is_empty(),
                Some(NodeKind::Element(e)) => {
                    matches!(e.tag.as_str(), "img" | "math" | "svg" | "hr")
                }
                _ => false,
            })
    }

    #[must_use]
    pub fn serialize_subtree_xml(&self, root: NodeId) -> String {
        let mut out = String::with_capacity(256);
        let (mut m, mut s) = (false, false);
        serialize_node(self, root, &mut out, &mut m, &mut s);
        out
    }
}
