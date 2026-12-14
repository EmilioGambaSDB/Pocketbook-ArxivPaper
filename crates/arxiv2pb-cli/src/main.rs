#![forbid(unsafe_code)]

//! Command-line entrypoint for `arxiv2pb` (`convert`, `send`, `zotero-sync`).

mod envfile;

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use arxiv2pb_core::{
    ArxivId, ConvertOptions, FigureColor, Limits, MathFormat, SafeFilename, convert_html_to_epub,
};
use arxiv2pb_net::{
    FetchedPaper, HttpFigureFetcher, SafeHttpClient, ZoteroInbox, fetch_paper, fetch_pdf,
    send_files,
};
use clap::{Args, Parser, Subcommand, ValueEnum};
use tracing::{Level, error, info, warn};

use crate::envfile::{ConfigError, EnvMap};

#[derive(Debug, Parser)]
#[command(
    name = "arxiv2pb",
    version,
    about = "Convert arXiv / alphaXiv papers into e-ink-native EPUB 3.3 files and send them to PocketBook"
)]
struct Cli {
    /// Enable debug logging on stderr.
    #[arg(short, long, global = true)]
    verbose: bool,

    #[command(subcommand)]
    command: Command,
}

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
struct ConvertArgs {
    /// Output directory for generated EPUB / PDF files.
    #[arg(short, long, default_value = "out")]
    output: PathBuf,

    /// Equation rendering format: 4-bit e-ink PNG (default), SVG, or native MathML.
    #[arg(long, value_enum, default_value_t = CliMathFormat::Png)]
    math_format: CliMathFormat,

    /// Shortcut for `--math-format mathml`.
    #[arg(long)]
    mathml: bool,

    /// Keep figures in full colour instead of converting to e-ink grayscale.
    #[arg(long)]
    color_figures: bool,

    /// Display-equation automatic line-break width in em (range 8..=200).
    #[arg(long, default_value_t = Limits::DEFAULT_EQ_MAX_WIDTH_EM)]
    eq_max_width: f32,

    /// Maximum figure width in pixels (range 100..=8192).
    #[arg(long, default_value_t = Limits::DEFAULT_MAX_FIGURE_WIDTH)]
    max_figure_width: u32,

    /// Fail instead of falling back to the original PDF when HTML is missing or invalid.
    #[arg(long)]
    no_pdf: bool,
}

impl ConvertArgs {
    fn to_options(&self) -> Result<ConvertOptions, ConfigError> {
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
enum Command {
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

    /// E-mail existing EPUB/PDF files to your PocketBook.
    Send {
        /// Paths to existing `.epub` or `.pdf` files.
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },

    /// Convert, send, and re-tag papers from your Zotero inbox.
    ZoteroSync {
        /// Only query and print the number of pending Zotero inbox items.
        #[arg(long)]
        check_only: bool,

        /// List pending Zotero items without converting, sending, or re-tagging.
        #[arg(long)]
        dry_run: bool,

        /// Convert and re-tag Zotero items without e-mailing them.
        #[arg(long)]
        no_send: bool,

        #[command(flatten)]
        opts: ConvertArgs,
    },
}

fn split_paper_refs(inputs: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for raw in inputs {
        for token in raw.split(|c: char| c == ',' || c.is_whitespace()) {
            if !token.is_empty() {
                out.push(token.to_owned());
            }
        }
    }
    out
}

fn convert_one_paper(
    client: &SafeHttpClient,
    id: &ArxivId,
    out_dir: &Path,
    options: &ConvertOptions,
    allow_pdf: bool,
) -> Result<PathBuf, String> {
    let (meta, fetched) =
        fetch_paper(client, id, allow_pdf).map_err(|e| format!("{id}: fetch failed: {e}"))?;
    info!("{id}: {}", meta.title);
    fs::create_dir_all(out_dir).map_err(|e| {
        format!(
            "failed to create output directory {}: {e}",
            out_dir.display()
        )
    })?;

    match fetched {
        FetchedPaper::Pdf { bytes } => {
            warn!("{id}: no HTML version on arXiv or ar5iv, falling back to PDF");
            let name = SafeFilename::from_paper(&meta, "pdf");
            let path = out_dir.join(name.as_str());
            fs::write(&path, &bytes)
                .map_err(|e| format!("failed to write {}: {e}", path.display()))?;
            Ok(path)
        }
        FetchedPaper::Html {
            source,
            final_url,
            bytes,
        } => {
            let name = SafeFilename::from_paper(&meta, "epub");
            let epub_path = out_dir.join(name.as_str());
            let file = File::create(&epub_path)
                .map_err(|e| format!("failed to create {}: {e}", epub_path.display()))?;
            let writer = BufWriter::new(file);
            let fig_fetcher = HttpFigureFetcher::new(client);

            match convert_html_to_epub(
                &meta,
                source,
                &final_url,
                &bytes,
                &fig_fetcher,
                options,
                writer,
            ) {
                Ok(stats) => {
                    info!(
                        "{id}: wrote {} from {} ({} equations, {} figures, {} fallback TeX)",
                        name.as_str(),
                        source.label(),
                        stats.math_rendered,
                        stats.figures_embedded,
                        stats.math_failed,
                    );
                    Ok(epub_path)
                }
                Err(err) => {
                    let _ = fs::remove_file(&epub_path);
                    if !allow_pdf {
                        return Err(format!("{id}: EPUB conversion failed: {err}"));
                    }
                    warn!("{id}: EPUB conversion failed ({err}), falling back to PDF");
                    let pdf_bytes = fetch_pdf(client, id)
                        .map_err(|e| format!("{id}: PDF fallback failed: {e}"))?;
                    let pdf_name = SafeFilename::from_paper(&meta, "pdf");
                    let pdf_path = out_dir.join(pdf_name.as_str());
                    fs::write(&pdf_path, &pdf_bytes)
                        .map_err(|e| format!("failed to write {}: {e}", pdf_path.display()))?;
                    Ok(pdf_path)
                }
            }
        }
    }
}

fn cmd_convert(
    env: &EnvMap,
    papers: &[String],
    send: bool,
    args: &ConvertArgs,
) -> Result<u8, ConfigError> {
    let refs = split_paper_refs(papers);
    if refs.is_empty() {
        return Err(ConfigError("No papers given".to_owned()));
    }
    let options = args.to_options()?;
    let smtp = if send { Some(env.smtp_config()?) } else { None };

    let client = SafeHttpClient::new();
    let allow_pdf = !args.no_pdf;
    let mut produced = Vec::new();
    let mut failures = 0u32;

    for raw_ref in &refs {
        let id = match ArxivId::parse(raw_ref) {
            Ok(id) => id,
            Err(err) => {
                error!("{err}");
                failures += 1;
                continue;
            }
        };
        match convert_one_paper(&client, &id, &args.output, &options, allow_pdf) {
            Ok(path) => {
                println!("{}", path.display());
                produced.push(path);
            }
            Err(msg) => {
                error!("{msg}");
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

fn cmd_send(env: &EnvMap, files: &[PathBuf]) -> Result<u8, ConfigError> {
    let cfg = env.smtp_config()?;
    if let Err(err) = send_files(files, &cfg) {
        error!("SMTP delivery failed: {err}");
        return Ok(1);
    }
    Ok(0)
}

fn cmd_zotero(
    env: &EnvMap,
    check_only: bool,
    dry_run: bool,
    no_send: bool,
    args: &ConvertArgs,
) -> Result<u8, ConfigError> {
    let zotero_cfg = env.zotero_config()?;
    let options = args.to_options()?;
    let client = SafeHttpClient::new();
    let inbox = ZoteroInbox::new(&client, zotero_cfg);

    if check_only {
        return match inbox.pending_count() {
            Ok(n) => {
                println!("{n}");
                Ok(0)
            }
            Err(err) => {
                error!("Zotero check failed: {err}");
                Ok(1)
            }
        };
    }

    let mut items = match inbox.pending() {
        Ok(items) => items,
        Err(err) => {
            error!("Zotero inbox query failed: {err}");
            return Ok(1);
        }
    };
    info!("Zotero inbox: {} item(s)", items.len());
    if items.is_empty() {
        return Ok(0);
    }

    let smtp = if dry_run || no_send {
        None
    } else {
        Some(env.smtp_config()?)
    };

    let allow_pdf = !args.no_pdf;
    let mut failures = 0u32;

    for item in &mut items {
        let Some(arxiv_id) = item.arxiv_id.clone() else {
            warn!("Skipping {:?}: no arXiv ID found", item.title);
            if !dry_run && let Err(err) = inbox.mark(item, false) {
                error!("Failed to mark Zotero item {}: {err}", item.key);
            }
            failures += 1;
            continue;
        };

        if dry_run {
            println!("would convert {arxiv_id}: {}", item.title);
            continue;
        }

        let delivered = convert_one_paper(&client, &arxiv_id, &args.output, &options, allow_pdf)
            .and_then(|path| {
                if let Some(cfg) = smtp.as_ref() {
                    send_files(std::slice::from_ref(&path), cfg)
                        .map_err(|e| format!("{arxiv_id}: SMTP delivery failed: {e}"))?;
                }
                Ok(path)
            });

        match delivered {
            Ok(path) => {
                if let Err(err) = inbox.mark(item, true) {
                    error!("{arxiv_id}: delivered but Zotero re-tag failed: {err}");
                    failures += 1;
                } else {
                    println!("{}", path.display());
                }
            }
            Err(msg) => {
                error!("{msg} ({})", item.title);
                if let Err(err) = inbox.mark(item, false) {
                    error!("Failed to mark Zotero item {} failed: {err}", item.key);
                }
                failures += 1;
            }
        }
    }

    Ok(u8::from(failures > 0))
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

    let env = EnvMap::load_dotenv(Path::new(".env"));

    let outcome = match &cli.command {
        Command::Convert { papers, send, opts } => cmd_convert(&env, papers, *send, opts),
        Command::Send { files } => cmd_send(&env, files),
        Command::ZoteroSync {
            check_only,
            dry_run,
            no_send,
            opts,
        } => cmd_zotero(&env, *check_only, *dry_run, *no_send, opts),
    };

    match outcome {
        Ok(code) => ExitCode::from(code),
        Err(cfg_err) => {
            error!("{cfg_err}");
            ExitCode::from(2)
        }
    }
}
