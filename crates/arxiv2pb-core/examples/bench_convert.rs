#![forbid(unsafe_code)]

//! Offline single-paper converter used by `tools/bench.sh` to measure exact end-to-end
//! CPU time, peak RSS (`/usr/bin/time -v`), and output EPUB size in an isolated process.

use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use arxiv2pb_core::{
    ArxivId, ConvertOptions, DocumentId, FigureColor, FigureFetchError, FigureFetcher, HtmlSource,
    Limits, MathFormat, PaperMeta, convert_html_to_epub,
};
use serde_json::Value;

struct OfflineCorpusFetcher {
    assets_dir: PathBuf,
    url_to_file: HashMap<String, String>,
    basename_to_file: HashMap<String, String>,
}

impl OfflineCorpusFetcher {
    fn from_meta(paper_dir: &Path, meta_json: &Value) -> Self {
        let mut url_to_file = HashMap::new();
        let mut basename_to_file = HashMap::new();
        if let Some(obj) = meta_json.get("assets").and_then(Value::as_object) {
            for (url, fname_val) in obj {
                if let Some(fname) = fname_val.as_str() {
                    url_to_file.insert(url.clone(), fname.to_owned());
                    if let Some(base) = url.rsplit('/').next() {
                        basename_to_file.insert(base.to_owned(), fname.to_owned());
                    }
                }
            }
        }
        Self {
            assets_dir: paper_dir.join("assets"),
            url_to_file,
            basename_to_file,
        }
    }

    fn resolve(&self, url: &str) -> Option<PathBuf> {
        let fname = self
            .url_to_file
            .get(url)
            .or_else(|| self.basename_to_file.get(url.rsplit('/').next()?))?;
        let mut comps = Path::new(fname).components();
        match (comps.next(), comps.next()) {
            (Some(std::path::Component::Normal(_)), None) => Some(self.assets_dir.join(fname)),
            _ => None,
        }
    }
}

impl FigureFetcher for OfflineCorpusFetcher {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        for (idx, url) in urls.iter().enumerate() {
            let res = match self.resolve(url) {
                Some(path) => fs::read(&path)
                    .map_err(|e| FigureFetchError::Failed(format!("{}: {e}", path.display()))),
                None => Err(FigureFetchError::Failed(format!("unmapped asset: {url}"))),
            };
            on_item(idx, res);
        }
    }
}

fn parse_meta(v: &Value) -> Result<(PaperMeta, HtmlSource, String), String> {
    let raw_id = v
        .get("arxiv_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "missing arxiv_id".to_owned())?;
    let arxiv_id = ArxivId::parse(raw_id).map_err(|e| e.to_string())?;
    let title = v
        .get("title")
        .and_then(Value::as_str)
        .unwrap_or(raw_id)
        .to_owned();
    let authors = v
        .get("authors")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().map(ToOwned::to_owned))
                .collect()
        })
        .unwrap_or_default();
    let published = v
        .get("published")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let primary_category = v
        .get("primary_category")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let base_url = v
        .get("base_url")
        .or_else(|| v.get("html_url"))
        .and_then(Value::as_str)
        .unwrap_or("https://arxiv.org/html/")
        .to_owned();
    let source = if base_url.contains("ar5iv") {
        HtmlSource::Ar5iv
    } else {
        HtmlSource::ArxivHtml
    };

    Ok((
        PaperMeta {
            id: DocumentId::Arxiv(arxiv_id),
            title,
            authors,
            abstract_text: String::new(),
            published,
            primary_category,
        },
        source,
        base_url,
    ))
}

fn parse_cli_args() -> Result<(PathBuf, PathBuf, String, MathFormat), String> {
    let mut args = env::args().skip(1);
    let usage = "usage: bench_convert <paper_dir> <out_epub> [png|svg|mathml]";
    let paper_dir = PathBuf::from(args.next().ok_or_else(|| usage.to_owned())?);
    let out_epub = PathBuf::from(args.next().ok_or_else(|| usage.to_owned())?);
    let mode = args.next().unwrap_or_else(|| "png".to_owned());
    let math_format = match mode.as_str() {
        "png" => MathFormat::Png4Bit,
        "svg" => MathFormat::Svg,
        "mathml" => MathFormat::MathMl,
        other => return Err(format!("unknown mode {other:?}")),
    };
    Ok((paper_dir, out_epub, mode, math_format))
}

fn run() -> Result<(), String> {
    let (paper_dir, out_epub, mode, math_format) = parse_cli_args()?;

    let meta_bytes =
        fs::read(paper_dir.join("meta.json")).map_err(|e| format!("read meta.json: {e}"))?;
    let meta_json: Value =
        serde_json::from_slice(&meta_bytes).map_err(|e| format!("parse meta.json: {e}"))?;
    let (meta, source, base_url) = parse_meta(&meta_json)?;
    let html_bytes =
        fs::read(paper_dir.join("paper.html")).map_err(|e| format!("read paper.html: {e}"))?;

    if let Some(parent) = out_epub.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    if fs::symlink_metadata(&out_epub).is_ok_and(|m| m.file_type().is_symlink()) {
        return Err(format!(
            "refusing to overwrite symlink {}",
            out_epub.display()
        ));
    }

    let fetcher = OfflineCorpusFetcher::from_meta(&paper_dir, &meta_json);
    let options = ConvertOptions::new(
        math_format,
        FigureColor::Grayscale,
        true,
        Limits::DEFAULT_EQ_MAX_WIDTH_EM,
        Limits::DEFAULT_MAX_FIGURE_WIDTH,
    )
    .map_err(|e| e.to_string())?;

    let t0 = Instant::now();
    let file =
        File::create(&out_epub).map_err(|e| format!("create {}: {e}", out_epub.display()))?;
    let stats = convert_html_to_epub(
        &meta,
        source,
        &base_url,
        &html_bytes,
        &fetcher,
        &options,
        BufWriter::new(file),
    )
    .map_err(|e| format!("convert failed: {e}"))?;
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;

    println!(
        "id={} mode={} wall_ms={elapsed_ms:.1} parse_ms={} cover_ms={} figures_ms={} math_ms={} write_ms={} epub_bytes={} math_rendered={} math_failed={} figures={} chapters={}",
        meta.id,
        mode,
        stats.parse_ms,
        stats.cover_ms,
        stats.figures_ms,
        stats.math_ms,
        stats.write_ms,
        stats.epub_bytes,
        stats.math_rendered,
        stats.math_failed,
        stats.figures_embedded,
        stats.chapters,
    );
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}
