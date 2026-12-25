#![forbid(unsafe_code)]
#![deny(clippy::print_stdout, clippy::print_stderr, clippy::dbg_macro)]

pub mod dom;
pub mod epub;
pub mod filename;
pub mod id;
pub mod math;
pub mod model;
pub mod passes;
pub mod raster;

pub use epub::{FigureFetchError, FigureFetcher, convert_html_to_epub};
pub use filename::SafeFilename;
pub use id::{ArxivId, InvalidArxivId};
pub use model::{
    ConvertError, ConvertOptions, ConvertStats, FigureColor, HtmlSource, InvalidOption, Limits,
    MathFormat, PaperMeta,
};
