#![forbid(unsafe_code)]

//! Companion CLI (`arxiv2pb-pdf`) converting local PDF files into e-ink-native EPUB 3.3 files.

mod arxiv_id;
mod extract;
mod html;
mod html_inline;
mod pipeline;
mod read;
mod smtp;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use arxiv2pb_core::{ConvertOptions, FigureColor, Limits, MathFormat};
use arxiv2pb_net::{SafeHttpClient, send_files};
use clap::{Args, Parser, ValueEnum};
use tracing::{Level, error, info};

use crate::extract::extract_pdf;
use crate::pipeline::{MetaOverrides, build_pdf_meta, convert_local_pdf, try_convert_online};
use crate::read::{ensure_out_dir, read_local_pdf_bounded};
use crate::smtp::load_smtp_from_env;

#[derive(Debug, Clone, Copy, ValueEnum)]
enum CliMathFormat {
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
struct RenderArgs {
    /// Equation rendering format when converting online LaTeXML HTML.
    #[arg(long, value_enum, default_value_t = CliMathFormat::Png)]
    math_format: CliMathFormat,

    /// Shortcut for `--math-format mathml`.
    #[arg(long, conflicts_with = "math_format")]
    mathml: bool,

    /// Keep figures in full colour instead of converting to e-ink grayscale.
    #[arg(long)]
    color_figures: bool,

    /// Kept for CLI parity with `arxiv2pb` (local PDF conversion never copies raw PDFs on error).
    #[arg(long)]
    no_pdf: bool,
}

#[derive(Debug, Parser)]
#[command(
    name = "arxiv2pb-pdf",
    version,
    about = "Convert local PDF files into e-ink-native EPUB 3.3 files"
)]
struct Cli {
    /// Paths to local `.pdf` files.
    #[arg(required = true)]
    files: Vec<PathBuf>,

    /// Output directory for generated EPUB files.
    #[arg(short, long, default_value = "out")]
    output: PathBuf,

    /// Override the extracted document title (single file only).
    #[arg(long)]
    title: Option<String>,

    /// Override extracted author(s); repeatable (single file only).
    #[arg(long = "author")]
    authors: Vec<String>,

    /// Override the extracted publication date, e.g. YYYY-MM-DD (single file only).
    #[arg(long)]
    published: Option<String>,

    /// Maximum allowed page count per PDF.
    #[arg(long, default_value_t = 500)]
    max_pages: u32,

    /// Fetch official arXiv/ar5iv HTML when an explicit arXiv ID is detected on page 1.
    #[arg(long)]
    online: bool,

    /// E-mail generated EPUBs to your PocketBook using SMTP environment variables.
    #[arg(long)]
    send: bool,

    #[command(flatten)]
    render: RenderArgs,

    /// Enable debug logging on stderr.
    #[arg(short, long)]
    verbose: bool,
}

impl RenderArgs {
    fn to_options(&self) -> Result<ConvertOptions, String> {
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
            Limits::DEFAULT_EQ_MAX_WIDTH_EM,
            Limits::DEFAULT_MAX_FIGURE_WIDTH,
        )
        .map_err(|e| e.to_string())
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let max_level = if cli.verbose {
        Level::DEBUG
    } else {
        Level::INFO
    };
    tracing_subscriber::fmt()
        .with_max_level(max_level)
        .with_writer(std::io::stderr)
        .without_time()
        .with_target(false)
        .init();

    match run(&cli) {
        Ok(code) => ExitCode::from(code),
        Err(err) => {
            error!("{err}");
            ExitCode::from(2)
        }
    }
}

fn run(cli: &Cli) -> Result<u8, String> {
    let has_override = cli.title.is_some() || !cli.authors.is_empty() || cli.published.is_some();
    if cli.files.len() > 1 && has_override {
        return Err("--title, --author, and --published require a single input file".to_owned());
    }
    if cli.max_pages == 0 {
        return Err("--max-pages must be greater than 0".to_owned());
    }
    let options = cli.render.to_options()?;
    let smtp = cli.send.then(load_smtp_from_env).transpose()?;
    ensure_out_dir(&cli.output)?;

    let client = cli.online.then(SafeHttpClient::new);
    let overrides = MetaOverrides {
        title: cli.title.as_deref(),
        authors: &cli.authors,
        published: cli.published.as_deref(),
    };
    let (mut produced, mut used_paths, mut failures) = (Vec::new(), HashSet::new(), 0u32);
    for path in &cli.files {
        match process_one_pdf(
            path,
            cli,
            client.as_ref(),
            &options,
            &overrides,
            &mut used_paths,
        ) {
            Ok(out_path) => {
                println!("{}", out_path.display());
                produced.push(out_path);
            }
            Err(err) => {
                error!("{err}");
                failures += 1;
            }
        }
    }
    if let Some(cfg) = smtp.as_ref()
        && !produced.is_empty()
        && let Err(err) = send_files(&produced, cfg)
    {
        error!("SMTP delivery failed: {err}");
        return Ok(1);
    }
    Ok(u8::from(failures > 0))
}

fn process_one_pdf(
    path: &Path,
    cli: &Cli,
    client: Option<&SafeHttpClient>,
    options: &ConvertOptions,
    overrides: &MetaOverrides<'_>,
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, String> {
    let bytes = read_local_pdf_bounded(path)?;
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("document");
    let extracted = extract_pdf(&bytes, cli.max_pages, stem)?;
    if let Some(client) = client
        && let Some(arxiv_id) = extracted.detect_arxiv_id()
    {
        info!(%arxiv_id, file = %path.display(), "detected explicit arXiv ID");
        if let Some(out_path) =
            try_convert_online(client, &arxiv_id, &cli.output, options, used_paths)
        {
            return Ok(out_path);
        }
    }
    let meta = build_pdf_meta(stem, &bytes, &extracted.metadata, overrides);
    convert_local_pdf(&meta, extracted, &cli.output, options, used_paths)
}
