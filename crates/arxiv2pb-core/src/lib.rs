#![forbid(unsafe_code)]
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod doc_id;
pub mod dom;
pub mod epub;
pub mod filename;
pub mod id;
pub mod math;
pub mod model;
pub mod passes;
pub mod raster;

pub use doc_id::{DocumentId, LocalDocKind, fnv1a_64_hex};
pub use epub::{
    FigureFetchError, FigureFetcher, convert_html_to_epub, convert_html_to_epub_with_mode,
};
pub use filename::SafeFilename;
pub use id::{ArxivId, InvalidArxivId};
pub use model::{
    ConvertError, ConvertOptions, ConvertStats, FigureColor, HtmlRootMode, HtmlSource,
    InvalidOption, LOCAL_BASE_SENTINEL, Limits, MathFormat, PaperMeta,
};
pub use passes::{ExtractedMeta, extract_html_meta};
