#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fs;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use arxiv2pb_core::{
    ArxivId, ConvertOptions, DocumentId, FigureColor, FigureFetchError, FigureFetcher, HtmlSource,
    MathFormat, PaperMeta, convert_html_to_epub,
};
use serde_json::Value;
use zip::ZipArchive;

/// Real offline corpus asset reader (reads real committed figure bytes from `tests/corpus/`, zero mocks).
struct CorpusFetcher {
    assets_dir: PathBuf,
    url_map: HashMap<String, String>,
}

impl CorpusFetcher {
    fn from_meta(paper_dir: &Path, meta_json: &Value) -> Self {
        let mut url_map = HashMap::new();
        if let Some(obj) = meta_json.get("assets").and_then(Value::as_object) {
            for (url, fname) in obj {
                if let Some(fname_str) = fname.as_str() {
                    url_map.insert(url.clone(), fname_str.to_owned());
                }
            }
        }
        Self {
            assets_dir: paper_dir.join("assets"),
            url_map,
        }
    }
}

impl FigureFetcher for CorpusFetcher {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        for (idx, url) in urls.iter().enumerate() {
            let res = if let Some(fname) = self.url_map.get(url) {
                fs::read(self.assets_dir.join(fname))
                    .map_err(|e| FigureFetchError::Failed(format!("{fname}: {e}")))
            } else {
                Err(FigureFetchError::BlockedHost(url.clone()))
            };
            on_item(idx, res);
        }
    }
}

fn load_corpus_paper(paper_id: &str) -> (PaperMeta, String, Vec<u8>, CorpusFetcher) {
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let paper_dir = manifest_dir.join("../../tests/corpus").join(paper_id);
    let meta_raw = fs::read_to_string(paper_dir.join("meta.json"))
        .expect("corpus meta.json should be readable");
    let meta_json: Value = serde_json::from_str(&meta_raw).expect("valid corpus meta.json");

    let meta = PaperMeta {
        id: DocumentId::Arxiv(ArxivId::parse(meta_json["arxiv_id"].as_str().unwrap()).unwrap()),
        title: meta_json["title"].as_str().unwrap().to_owned(),
        authors: meta_json["authors"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect(),
        abstract_text: String::new(),
        published: meta_json["published"].as_str().map(str::to_owned),
        primary_category: meta_json["primary_category"].as_str().map(str::to_owned),
    };
    let base_url = meta_json["base_url"].as_str().unwrap().to_owned();
    let html_bytes =
        fs::read(paper_dir.join("paper.html")).expect("corpus paper.html should be readable");
    let fetcher = CorpusFetcher::from_meta(&paper_dir, &meta_json);
    (meta, base_url, html_bytes, fetcher)
}

fn verify_epub_zip_invariants(epub_bytes: &[u8], label: &str) {
    let mut archive = ZipArchive::new(Cursor::new(epub_bytes)).expect("valid ZIP");
    {
        let mut first = archive.by_index(0).expect("non-empty archive");
        assert_eq!(
            first.name().unwrap().as_ref(),
            "mimetype",
            "mimetype must be first ZIP entry"
        );
        assert_eq!(
            first.compression(),
            zip::CompressionMethod::Stored,
            "mimetype must be uncompressed (Stored)"
        );
        let mut content = Vec::new();
        first.read_to_end(&mut content).unwrap();
        assert_eq!(content, b"application/epub+zip");
    }

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).unwrap();
        let entry_name = entry.name().unwrap().into_owned();
        if Path::new(&entry_name)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("xhtml"))
        {
            let mut text = String::new();
            entry.read_to_string(&mut text).unwrap();
            let lower = text.to_ascii_lowercase();
            assert!(
                !lower.contains("<script"),
                "<script found in {entry_name} ({label})"
            );
            assert!(
                !lower.contains("mailto:"),
                "mailto: found in {entry_name} ({label})"
            );
            assert!(
                !lower.contains("ltx_role_email"),
                "ltx_role_email found in {entry_name} ({label})"
            );
            assert!(
                !lower.contains("javascript:"),
                "javascript: found in {entry_name} ({label})"
            );
        }
    }
}

struct CorpusPaperRef<'a> {
    id: &'a str,
    meta: &'a PaperMeta,
    base_url: &'a str,
    html_bytes: &'a [u8],
    fetcher: &'a CorpusFetcher,
}

#[test]
fn real_cc_by_corpus_converts_and_passes_epubcheck_in_all_three_math_modes() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let epubcheck_script = repo_root.join("tools/epubcheck.sh");
    assert!(
        epubcheck_script.is_file(),
        "tools/epubcheck.sh must exist at {}",
        epubcheck_script.display()
    );

    let out_dir = repo_root.join(".cache/e2e-epubs");
    fs::create_dir_all(&out_dir).unwrap();

    let modes = [
        ("png", MathFormat::Png4Bit),
        ("svg", MathFormat::Svg),
        ("mathml", MathFormat::MathMl),
    ];
    let mut generated_paths = Vec::new();
    for paper_id in ["2312.00752", "2612.15457", "2612.15470"] {
        let (meta, base_url, html_bytes, fetcher) = load_corpus_paper(paper_id);
        let paper = CorpusPaperRef {
            id: paper_id,
            meta: &meta,
            base_url: &base_url,
            html_bytes: &html_bytes,
            fetcher: &fetcher,
        };
        for (mode_label, math_format) in modes {
            generated_paths.push(convert_and_verify_mode(
                &paper,
                mode_label,
                math_format,
                &out_dir,
            ));
        }
    }

    run_epubcheck_batches(&epubcheck_script, &generated_paths);
}

fn convert_and_verify_mode(
    paper: &CorpusPaperRef<'_>,
    mode_label: &str,
    math_format: MathFormat,
    out_dir: &Path,
) -> PathBuf {
    let opts = ConvertOptions::new(math_format, FigureColor::Grayscale, true, 28.0, 1400).unwrap();
    let mut buf = Cursor::new(Vec::new());
    let stats = convert_html_to_epub(
        paper.meta,
        HtmlSource::ArxivHtml,
        paper.base_url,
        paper.html_bytes,
        paper.fetcher,
        &opts,
        &mut buf,
    )
    .expect("corpus conversion should succeed");

    let epub_bytes = buf.into_inner();
    assert_eq!(stats.epub_bytes as usize, epub_bytes.len());
    assert!(
        stats.chapters >= 3,
        "{}/{mode_label}: expected >= 3 chapters",
        paper.id
    );
    assert!(
        stats.math_rendered > 0,
        "{}/{mode_label}: expected rendered math",
        paper.id
    );
    let total_math = stats.math_rendered + stats.math_failed;
    let clean_pct = (stats.math_rendered as f64) * 100.0 / (total_math as f64);
    assert!(
        clean_pct >= 95.0,
        "{}/{mode_label}: math clean rate {clean_pct:.1}% < 95%",
        paper.id
    );
    assert!(
        stats.figures_embedded > 0,
        "{}/{mode_label}: expected embedded figures",
        paper.id
    );
    verify_epub_zip_invariants(&epub_bytes, &format!("{}/{mode_label}", paper.id));

    let out_path = out_dir.join(format!("{}_{mode_label}.epub", paper.id));
    fs::write(&out_path, &epub_bytes).unwrap();
    out_path
}

fn run_epubcheck_batches(epubcheck_script: &Path, generated_paths: &[PathBuf]) {
    // Validate ALL 9 real EPUBs with W3C epubcheck 5.1.0 (--failonwarnings: 0 errors, 0 warnings)
    // in bounded parallel batches of 3 so CI stays fast without spiking JVM RAM.
    for batch in generated_paths.chunks(3) {
        std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|path| {
                    scope.spawn(move || {
                        let output = Command::new(epubcheck_script)
                            .arg(path)
                            .output()
                            .expect("tools/epubcheck.sh should execute");
                        (path, output)
                    })
                })
                .collect();
            for handle in handles {
                let (path, output) = handle.join().expect("epubcheck thread should not panic");
                assert!(
                    output.status.success(),
                    "epubcheck 5.1.0 failed on {}:\nSTDOUT:\n{}\nSTDERR:\n{}",
                    path.display(),
                    String::from_utf8_lossy(&output.stdout),
                    String::from_utf8_lossy(&output.stderr)
                );
            }
        });
    }
}
