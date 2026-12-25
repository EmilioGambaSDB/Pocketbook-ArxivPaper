//! CLI argument definitions (`clap`) for `arxiv2pb`.

use std::path::PathBuf;

use arxiv2pb_core::{ConvertOptions, FigureColor, Limits, MathFormat};
use clap::{Args, Parser, Subcommand, ValueEnum};

use crate::envfile::ConfigError;

#[derive(Debug, Parser)]
#[command(
    name = "arxiv2pb",
    version,
    about = "Convert arXiv / alphaXiv papers into e-ink-native EPUB 3.3 files and send them to PocketBook"
)]
pub(crate) struct Cli {
    /// Enable debug logging on stderr.
    #[arg(short, long, global = true)]
    pub(crate) verbose: bool,

    #[command(subcommand)]
    pub(crate) command: Command,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub(crate) enum CliMathFormat {
    Png,
    Svg,
    Mathml,
}

impl From<CliMathFormat> for MathFormat {
    fn from(value: CliMathFormat) -> Self {
        match value {
            CliMathFormat::Png => Self::Png4Bit,
            CliMathFormat::Svg => Self::Svg,
            CliMathFormat::Mathml => Self::MathMl,
        }
    }
}

#[derive(Debug, Args)]
pub(crate) struct ConvertArgs {
    /// Output directory for generated EPUB / PDF files.
    #[arg(short, long, default_value = "out")]
    pub(crate) output: PathBuf,

    /// Equation rendering format: 4-bit e-ink PNG (default), SVG, or native MathML.
    #[arg(long, value_enum, default_value_t = CliMathFormat::Png)]
    pub(crate) math_format: CliMathFormat,

    /// Shortcut for `--math-format mathml`.
    #[arg(long, conflicts_with = "math_format")]
    pub(crate) mathml: bool,

    /// Keep figures in full colour instead of converting to e-ink grayscale.
    #[arg(long)]
    pub(crate) color_figures: bool,

    /// Display-equation automatic line-break width in em (range 8..=200).
    #[arg(long, default_value_t = Limits::DEFAULT_EQ_MAX_WIDTH_EM)]
    pub(crate) eq_max_width: f32,

    /// Maximum figure width in pixels (range 100..=8192).
    #[arg(long, default_value_t = Limits::DEFAULT_MAX_FIGURE_WIDTH)]
    pub(crate) max_figure_width: u32,

    /// Fail instead of falling back to the original PDF when HTML is missing or invalid.
    #[arg(long)]
    pub(crate) no_pdf: bool,
}

impl ConvertArgs {
    pub(crate) fn to_options(&self) -> Result<ConvertOptions, ConfigError> {
        let math_format = if self.mathml {
            MathFormat::MathMl
        } else {
            self.math_format.into()
        };
        let figure_color = if self.color_figures {
            FigureColor::Color
        } else {
            FigureColor::Grayscale
        };
        ConvertOptions::new(
            math_format,
            figure_color,
            true,
            self.eq_max_width,
            self.max_figure_width,
        )
        .map_err(|e| ConfigError(e.to_string()))
    }
}

#[derive(Debug, Subcommand)]
pub(crate) enum Command {
    /// Convert arXiv IDs or arXiv/alphaXiv URLs into EPUB 3.3 files.
    Convert {
        /// Paper IDs or URLs (may also be separated by spaces, commas, or newlines).
        #[arg(required = true)]
        papers: Vec<String>,

        /// E-mail generated files to your PocketBook via Send-to-PocketBook SMTP.
        #[arg(long)]
        send: bool,

        #[command(flatten)]
        opts: ConvertArgs,
    },

    /// Convert local `.html`/`.htm`/`.pdf` files into EPUB 3.3 files.
    ConvertFile {
        /// Paths to local `.html`, `.htm`, or `.pdf` files.
        #[arg(required = true)]
        files: Vec<PathBuf>,

        /// Override the extracted document title (single file only).
        #[arg(long)]
        title: Option<String>,

        /// Override extracted author(s); repeatable (single file only).
        #[arg(long = "author")]
        authors: Vec<String>,

        /// Override the extracted publication date, e.g. YYYY-MM-DD (single file only).
        #[arg(long)]
        published: Option<String>,

        /// Require LaTeXML `.ltx_document` root instead of accepting `<article>`/`<main>`/`<body>`.
        #[arg(long)]
        strict_latexml: bool,

        /// Skip all remote `http(s)` image fetches (resolve local relative images only).
        #[arg(long)]
        offline: bool,

        /// For local `.pdf` files, fetch arXiv/ar5iv HTML when an explicit arXiv ID appears on page 1.
        #[arg(long)]
        online: bool,

        /// E-mail generated files to your PocketBook via Send-to-PocketBook SMTP.
        #[arg(long)]
        send: bool,

        #[command(flatten)]
        opts: ConvertArgs,
    },

    /// E-mail existing EPUB/PDF files to your PocketBook.
    Send {
        /// Paths to existing `.epub` or `.pdf` files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },

    /// Convert, send, and re-tag papers from your Zotero inbox.
    ZoteroSync {
        /// Only query and print the number of pending Zotero inbox items.
        #[arg(long, conflicts_with_all = ["dry_run", "no_send"])]
        check_only: bool,

        /// List pending Zotero items without converting, sending, or re-tagging.
        #[arg(long, conflicts_with = "no_send")]
        dry_run: bool,

        /// Convert and re-tag Zotero items without e-mailing them.
        #[arg(long)]
        no_send: bool,

        #[command(flatten)]
        opts: ConvertArgs,
    },
}
