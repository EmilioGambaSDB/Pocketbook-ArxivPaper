//! Direct streaming EPUB 3.3 ZIP writer and end-to-end sans-IO HTML-to-EPUB conversion pipeline.

mod figures;
mod math_assets;
mod nav;
mod package;

use std::collections::HashSet;
use std::io::{Seek, Write};

use thiserror::Error;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::dom::parse_html;
use crate::model::{ConvertError, ConvertOptions, ConvertStats, HtmlSource, Limits, PaperMeta};
use crate::passes::{extract_and_sanitize, transform_and_serialize};
use crate::raster::make_cover_png;

use self::figures::{process_external_figures, process_inline_svgs};
use self::math_assets::process_math;
use self::nav::{build_nav_xhtml, build_toc_ncx};
use self::package::build_content_opf;

const EPUB_CSS: &str = include_str!("../epub.css");

const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="EPUB/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

const COVER_XHTML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="en" lang="en">
<head>
<meta charset="UTF-8"/>
<title>Cover</title>
<link rel="stylesheet" type="text/css" href="style/paper.css"/>
</head>
<body class="cover-page">
<div class="cover"><img src="images/cover.png" alt="Cover"/></div>
</body>
</html>
"#;

/// Error returned by a [`FigureFetcher`] for a single figure URL.
#[derive(Debug, Clone, Error)]
pub enum FigureFetchError {
    #[error("external figure host blocked by allowlist: {0}")]
    BlockedHost(String),
    #[error("figure download failed: {0}")]
    Failed(String),
}

/// Sans-IO boundary for fetching external paper figures.
///
/// Implementations may download figures concurrently (e.g. a 4-thread pool in `arxiv2pb-net`)
/// and invoke `on_item` as each figure completes so `arxiv2pb-core` decodes, encodes, and streams
/// finished bytes 1-at-a-time directly into the EPUB `ZipWriter`.
pub trait FigureFetcher: Sync {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    );
}

pub(crate) struct ManifestAsset {
    pub(crate) id: String,
    pub(crate) href: String,
    pub(crate) media_type: &'static str,
}

pub(crate) struct EpubArchive<W: Write + Seek> {
    zip: ZipWriter<W>,
    written_hrefs: HashSet<String>,
    pub(crate) assets: Vec<ManifestAsset>,
}

impl<W: Write + Seek> EpubArchive<W> {
    fn new(writer: W) -> Result<Self, ConvertError> {
        let mut archive = Self {
            zip: ZipWriter::new(writer),
            written_hrefs: HashSet::new(),
            assets: Vec::new(),
        };
        // EPUB OCF 3.3 §4.2: `mimetype` MUST be the first entry, Stored uncompressed.
        archive.write_entry("mimetype", b"application/epub+zip", false)?;
        archive.write_entry("META-INF/container.xml", CONTAINER_XML.as_bytes(), true)?;
        archive.write_entry("EPUB/style/paper.css", EPUB_CSS.as_bytes(), true)?;
        Ok(archive)
    }

    pub(crate) fn write_entry(
        &mut self,
        zip_path: &str,
        bytes: &[u8],
        compress: bool,
    ) -> Result<(), ConvertError> {
        let opts = if compress {
            SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .compression_level(Some(6))
        } else {
            SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
        };
        self.zip
            .start_file(zip_path, opts)
            .map_err(|e| ConvertError::Io(std::io::Error::other(e.to_string())))?;
        self.zip.write_all(bytes)?;
        Ok(())
    }

    pub(crate) fn add_image_asset(
        &mut self,
        prefix: &str,
        ext: &str,
        media_type: &'static str,
        bytes: &[u8],
        compress: bool,
    ) -> Result<String, ConvertError> {
        let hash = fnv1a_64_hex(prefix.as_bytes(), bytes);
        let href = format!("images/{prefix}_{hash}.{ext}");
        if self.written_hrefs.insert(href.clone()) {
            self.write_entry(&format!("EPUB/{href}"), bytes, compress)?;
            let id = format!("asset_{}", self.assets.len());
            self.assets.push(ManifestAsset {
                id,
                href: href.clone(),
                media_type,
            });
        }
        Ok(href)
    }

    fn finish(self) -> Result<u64, ConvertError> {
        let mut inner = self
            .zip
            .finish()
            .map_err(|e| ConvertError::Io(std::io::Error::other(e.to_string())))?;
        Ok(inner.stream_position()?)
    }
}

/// Converts raw LaTeXML HTML bytes into a complete, W3C `epubcheck 5.1.0`-clean EPUB 3.3 archive
/// streamed directly into `writer`.
pub fn convert_html_to_epub<W: Write + Seek>(
    meta: &PaperMeta,
    source: HtmlSource,
    base_url: &str,
    html_bytes: &[u8],
    fetcher: &dyn FigureFetcher,
    options: &ConvertOptions,
    writer: W,
) -> Result<ConvertStats, ConvertError> {
    if html_bytes.len() > Limits::MAX_HTML_BYTES {
        return Err(ConvertError::HtmlTooLarge {
            actual: html_bytes.len(),
            limit: Limits::MAX_HTML_BYTES,
        });
    }

    let t_parse = std::time::Instant::now();
    let mut dom = parse_html(html_bytes);
    let (article, effective_base) = extract_and_sanitize(&mut dom, base_url, meta)?;
    let chars = dom.text_char_count(article);
    if chars < Limits::MIN_HTML_TEXT_CHARS {
        return Err(ConvertError::HtmlTooShort {
            chars,
            min: Limits::MIN_HTML_TEXT_CHARS,
        });
    }

    let mut archive = EpubArchive::new(writer)?;
    let mut stats = ConvertStats {
        parse_ms: t_parse.elapsed().as_millis() as u32,
        ..ConvertStats::default()
    };

    let t_cover = std::time::Instant::now();
    if options.include_cover() {
        let cover_png = make_cover_png(meta).map_err(|e| ConvertError::Raster(e.to_string()))?;
        archive.write_entry("EPUB/images/cover.png", &cover_png, false)?;
        archive.write_entry("EPUB/cover.xhtml", COVER_XHTML.as_bytes(), true)?;
    }
    stats.cover_ms = t_cover.elapsed().as_millis() as u32;

    let t_figs = std::time::Instant::now();
    process_inline_svgs(&mut dom, article, options, &mut archive, &mut stats)?;
    process_external_figures(
        &mut dom,
        article,
        &effective_base,
        fetcher,
        options,
        &mut archive,
        &mut stats,
    )?;
    stats.figures_ms = t_figs.elapsed().as_millis() as u32;

    let t_math = std::time::Instant::now();
    process_math(&mut dom, article, options, &mut archive, &mut stats)?;
    stats.math_ms = t_math.elapsed().as_millis() as u32;

    let t_write = std::time::Instant::now();
    let chapters = transform_and_serialize(&mut dom, article, meta, source);
    stats.chapters = chapters.len();
    for ch in &chapters {
        archive.write_entry(&format!("EPUB/{}", ch.file_name), ch.xhtml.as_bytes(), true)?;
    }
    archive.write_entry(
        "EPUB/nav.xhtml",
        build_nav_xhtml(&chapters).as_bytes(),
        true,
    )?;
    archive.write_entry(
        "EPUB/toc.ncx",
        build_toc_ncx(meta, &chapters).as_bytes(),
        true,
    )?;
    let opf = build_content_opf(meta, options.include_cover(), &chapters, &archive.assets);
    archive.write_entry("EPUB/content.opf", opf.as_bytes(), true)?;

    stats.epub_bytes = archive.finish()?;
    stats.write_ms = t_write.elapsed().as_millis() as u32;
    Ok(stats)
}

fn fnv1a_64_hex(prefix: &[u8], data: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in prefix.iter().chain(std::iter::once(&0xFFu8)).chain(data) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
