//! Read-only traversal, text extraction, and subtree serialization helpers on [`Dom`].

use super::{Dom, Element, NodeId, NodeKind, serialize_node};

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
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.get(id) {
                if let NodeKind::Text(t) = &node.kind {
                    out.push_str(t);
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        out
    }

    #[must_use]
    pub fn text_char_count(&self, root: NodeId) -> usize {
        let mut count = 0usize;
        let mut stack = vec![root];
        while let Some(id) = stack.pop() {
            if let Some(node) = self.get(id) {
                if let NodeKind::Text(t) = &node.kind {
                    count += t.chars().filter(|c| !c.is_whitespace()).count();
                }
                stack.extend(node.children.iter().rev().copied());
            }
        }
        count
    }

    #[must_use]
    pub fn has_meaningful_content(&self, root: NodeId) -> bool {
        let mut stack = self.children(root);
        while let Some(id) = stack.pop() {
            let Some(node) = self.get(id) else {
                continue;
            };
            match &node.kind {
                NodeKind::Text(t) if !t.trim().is_empty() => return true,
                NodeKind::Element(e) if matches!(e.tag.as_str(), "img" | "math" | "svg" | "hr") => {
                    return true;
                }
                _ => stack.extend(node.children.iter().rev().copied()),
            }
        }
        false
    }

    #[must_use]
    pub fn serialize_subtree_xml(&self, root: NodeId) -> String {
        let mut out = String::with_capacity(256);
        let (mut m, mut s) = (false, false);
        serialize_node(self, root, &mut out, &mut m, &mut s);
        out
    }
}
