//! `convert` and `send` subcommand handlers plus shared paper conversion pipeline.

use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use arxiv2pb_core::{ArxivId, ConvertOptions, PaperMeta, SafeFilename, convert_html_to_epub};
use arxiv2pb_net::{
    FetchedPaper, HttpFigureFetcher, SafeHttpClient, fetch_paper, fetch_pdf, send_files,
};
use tracing::{error, info, warn};

use crate::cli::ConvertArgs;
use crate::envfile::{ConfigError, EnvMap};

pub(crate) fn cmd_convert(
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
        match convert_one_paper(&client, &id, &args.output, &options, !args.no_pdf) {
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

pub(crate) fn cmd_send(env: &EnvMap, files: &[PathBuf]) -> Result<u8, ConfigError> {
    let cfg = env.smtp_config()?;
    if let Err(err) = send_files(files, &cfg) {
        error!("SMTP delivery failed: {err}");
        return Ok(1);
    }
    Ok(0)
}

pub(crate) fn convert_one_paper(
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
            write_pdf(&meta, out_dir, &bytes)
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
            let fig_fetcher = HttpFigureFetcher::new(client);
            match convert_html_to_epub(
                &meta,
                source,
                &final_url,
                &bytes,
                &fig_fetcher,
                options,
                BufWriter::new(file),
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
                    let pdf = fetch_pdf(client, id)
                        .map_err(|e| format!("{id}: PDF fallback failed: {e}"))?;
                    write_pdf(&meta, out_dir, &pdf)
                }
            }
        }
    }
}

fn write_pdf(meta: &PaperMeta, out_dir: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    let path = out_dir.join(SafeFilename::from_paper(meta, "pdf").as_str());
    fs::write(&path, bytes).map_err(|e| format!("failed to write {}: {e}", path.display()))?;
    Ok(path)
}

fn split_paper_refs(inputs: &[String]) -> Vec<String> {
    inputs
        .iter()
        .flat_map(|raw| raw.split(|c: char| c == ',' || c.is_whitespace()))
        .filter(|tok| !tok.is_empty())
        .map(str::to_owned)
        .collect()
}
