//! Declarative, composable DOM cleanup and XHTML 5 transform pipeline.
//!
//! To add a new LaTeXML cleanup pass, implement `fn(&mut Dom, NodeId)` in a focused submodule
//! and register it in [`PRE_SPLIT_PASSES`] or [`POST_FOOTNOTE_PASSES`].

pub mod allowlist;
pub mod chapters;
pub mod equations;
pub mod footnotes;
pub mod latexml_media;
pub mod nesting;
pub mod sanitize;

use crate::dom::{Dom, NodeId};
use crate::model::{HtmlSource, PaperMeta};

pub use chapters::ChapterXhtml;
pub use sanitize::extract_and_sanitize;

/// Uniform signature for composable DOM cleanup passes.
pub type TreePass = fn(&mut Dom, NodeId);

/// Ordered structural passes run on the sanitized `<article>` before chapter splitting.
pub const PRE_SPLIT_PASSES: &[TreePass] = &[
    equations::flatten_equation_tables,
    nesting::fix_block_nesting,
    nesting::cleanup_structural_validity,
];

/// Ordered structural repair passes run on each chapter after footnote relocation.
pub const POST_FOOTNOTE_PASSES: &[TreePass] = &[
    nesting::fix_block_nesting,
    nesting::cleanup_structural_validity,
];

/// Runs the full declarative transform pipeline on `article` and serializes each chapter to XHTML 5.
#[must_use]
pub fn transform_and_serialize(
    dom: &mut Dom,
    article: NodeId,
    meta: &PaperMeta,
    source: HtmlSource,
) -> Vec<ChapterXhtml> {
    for pass in PRE_SPLIT_PASSES {
        pass(dom, article);
    }

    let mut chapters = chapters::split_chapters(dom, article);
    footnotes::move_footnotes(dom, &mut chapters);

    for ch in &chapters {
        for &node in &ch.nodes {
            for pass in POST_FOOTNOTE_PASSES {
                pass(dom, node);
            }
        }
    }

    chapters::deduplicate_ids(dom, &chapters);
    chapters::fix_cross_chapter_links(dom, &chapters);
    chapters::serialize_chapters(dom, &chapters, meta, source)
}
