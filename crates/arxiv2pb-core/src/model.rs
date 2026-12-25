//! Core domain models, validated conversion options, and hard runtime budgets.

use thiserror::Error;

use crate::doc_id::DocumentId;

/// Sentinel base URL passed when converting local HTML documents without a remote origin.
pub const LOCAL_BASE_SENTINEL: &str = "arxiv2pb-local://document/";

/// Hard security & resource limits shared across crates.
pub struct Limits;

impl Limits {
    pub const MAX_HTML_BYTES: usize = 32 * 1024 * 1024;
    pub const MAX_HTML_DEPTH: usize = 512;
    pub const MAX_FIGURE_BYTES: usize = 15 * 1024 * 1024;
    pub const MAX_PDF_BYTES: usize = 20 * 1024 * 1024;
    pub const MAX_SMTP_ATTACHMENT_BYTES: usize = 20 * 1024 * 1024;
    pub const MAX_DECODE_PIXELS: u64 = 16_000_000;
    pub const MAX_FIGURES_PER_PAPER: usize = 256;
    pub const MAX_UNIQUE_EQUATIONS: usize = 4_096;
    pub const MAX_REDIRECTS: usize = 5;
    pub const ZOTERO_412_RETRIES: usize = 2;
    pub const MIN_HTML_TEXT_CHARS: usize = 1_500;
    pub const EQ_PX_PER_EM: f32 = 50.0;
    pub const DEFAULT_EQ_MAX_WIDTH_EM: f32 = 28.0;
    pub const DEFAULT_MAX_FIGURE_WIDTH: u32 = 1_400;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaperMeta {
    pub id: DocumentId,
    pub title: String,
    pub authors: Vec<String>,
    pub abstract_text: String,
    pub published: Option<String>,
    pub primary_category: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HtmlSource {
    ArxivHtml,
    Ar5iv,
    LocalHtml,
    LocalPdf,
}

impl HtmlSource {
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::ArxivHtml => "arXiv HTML",
            Self::Ar5iv => "ar5iv",
            Self::LocalHtml => "local HTML",
            Self::LocalPdf => "local PDF",
        }
    }
}

/// Controls which DOM root elements are accepted during HTML extraction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum HtmlRootMode {
    #[default]
    LatexMlOnly,
    ArticleOrBody,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MathFormat {
    #[default]
    Png4Bit,
    Svg,
    MathMl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FigureColor {
    #[default]
    Grayscale,
    Color,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("invalid conversion option: {0}")]
pub struct InvalidOption(pub String);

#[derive(Debug, Clone, PartialEq)]
pub struct ConvertOptions {
    math_format: MathFormat,
    figure_color: FigureColor,
    include_cover: bool,
    eq_max_width_em: f32,
    max_figure_width: u32,
}

impl ConvertOptions {
    pub fn new(
        math_format: MathFormat,
        figure_color: FigureColor,
        include_cover: bool,
        eq_max_width_em: f32,
        max_figure_width: u32,
    ) -> Result<Self, InvalidOption> {
        if !eq_max_width_em.is_finite() || !(8.0..=200.0).contains(&eq_max_width_em) {
            return Err(InvalidOption(format!(
                "eq_max_width_em must be in [8.0, 200.0], got {eq_max_width_em}"
            )));
        }
        if !(100..=8192).contains(&max_figure_width) {
            return Err(InvalidOption(format!(
                "max_figure_width must be in [100, 8192], got {max_figure_width}"
            )));
        }
        Ok(Self {
            math_format,
            figure_color,
            include_cover,
            eq_max_width_em,
            max_figure_width,
        })
    }

    #[must_use]
    pub const fn math_format(&self) -> MathFormat {
        self.math_format
    }

    #[must_use]
    pub const fn figure_color(&self) -> FigureColor {
        self.figure_color
    }

    #[must_use]
    pub const fn include_cover(&self) -> bool {
        self.include_cover
    }

    #[must_use]
    pub const fn eq_max_width_em(&self) -> f32 {
        self.eq_max_width_em
    }

    #[must_use]
    pub const fn max_figure_width(&self) -> u32 {
        self.max_figure_width
    }
}

impl Default for ConvertOptions {
    fn default() -> Self {
        Self {
            math_format: MathFormat::Png4Bit,
            figure_color: FigureColor::Grayscale,
            include_cover: true,
            eq_max_width_em: Limits::DEFAULT_EQ_MAX_WIDTH_EM,
            max_figure_width: Limits::DEFAULT_MAX_FIGURE_WIDTH,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConvertStats {
    pub math_rendered: usize,
    pub math_failed: usize,
    pub figures_embedded: usize,
    pub figures_failed: usize,
    pub figures_blocked: usize,
    pub chapters: usize,
    pub epub_bytes: u64,
    pub parse_ms: u32,
    pub cover_ms: u32,
    pub figures_ms: u32,
    pub math_ms: u32,
    pub write_ms: u32,
}

#[derive(Debug, Error)]
pub enum ConvertError {
    #[error("HTML exceeds maximum size limit ({actual} > {limit} bytes)")]
    HtmlTooLarge { actual: usize, limit: usize },
    #[error("HTML exceeds maximum nesting depth ({depth} > {limit})")]
    HtmlTooDeep { depth: usize, limit: usize },
    #[error("page does not look like a LaTeXML paper (no .ltx_document element)")]
    NotLatexMl,
    #[error("HTML document has no extractable content root (<article>, <main>, or <body>)")]
    NoContentRoot,
    #[error(
        "extracted HTML text is too short ({chars} < {min} chars); LaTeXML conversion likely failed"
    )]
    HtmlTooShort { chars: usize, min: usize },
    #[error("too many figures in paper ({count} > {limit})")]
    TooManyFigures { count: usize, limit: usize },
    #[error("too many unique equations in paper ({count} > {limit})")]
    TooManyEquations { count: usize, limit: usize },
    #[error("rasterization error: {0}")]
    Raster(String),
    #[error("EPUB archive write error: {0}")]
    Io(#[from] std::io::Error),
}
