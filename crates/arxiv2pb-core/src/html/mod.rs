//! HTML parsing (`html5ever` `u32` arena), allowlist sanitization, and XHTML 5 transforms.

pub mod arena;
pub mod sanitize;
pub mod transform;

pub use arena::{Arena, Attr, ElementData, Node, NodeId, NodeKind, Ns, parse_html};
pub use sanitize::extract_and_sanitize;
pub use transform::{ChapterXhtml, transform_and_serialize};
