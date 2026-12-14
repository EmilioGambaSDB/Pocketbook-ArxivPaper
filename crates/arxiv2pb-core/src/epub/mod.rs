//! Direct streaming EPUB 3.3 ZIP writer and end-to-end sans-IO HTML-to-EPUB conversion pipeline.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{Seek, Write};

use rayon::prelude::*;
use thiserror::Error;
use url::Url;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipWriter};

use crate::html::arena::{Arena, Attr, NodeId, Ns, push_xml_attr, push_xml_text};
use crate::html::{ChapterXhtml, extract_and_sanitize, parse_html, transform_and_serialize};
use crate::math::{
    MathJob, normalized_dedup_key, render_equations_parallel, render_normalized_svg,
};
use crate::model::{
    ConvertError, ConvertOptions, ConvertStats, HtmlSource, Limits, MathFormat, PaperMeta,
};
use crate::raster::{
    encode_figure, inline_svg_to_gray4_png, make_cover_png, safe_usvg_options,
    svg_to_gray4_png_with_opts,
};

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

struct ManifestAsset {
    id: String,
    href: String,
    media_type: &'static str,
}

struct EpubArchive<W: Write + Seek> {
    zip: ZipWriter<W>,
    written_hrefs: HashSet<String>,
    assets: Vec<ManifestAsset>,
}

impl<W: Write + Seek> EpubArchive<W> {
    fn new(writer: W) -> Result<Self, ConvertError> {
        let mut zip = ZipWriter::new(writer);
        // EPUB OCF 3.3 §4.2: `mimetype` MUST be the first entry, Stored uncompressed.
        zip.start_file("mimetype", stored_opts())
            .map_err(|e| zip_to_io(&e))?;
        zip.write_all(b"application/epub+zip")?;

        zip.start_file("META-INF/container.xml", deflated_opts())
            .map_err(|e| zip_to_io(&e))?;
        zip.write_all(CONTAINER_XML.as_bytes())?;

        zip.start_file("EPUB/style/paper.css", deflated_opts())
            .map_err(|e| zip_to_io(&e))?;
        zip.write_all(EPUB_CSS.as_bytes())?;

        Ok(Self {
            zip,
            written_hrefs: HashSet::new(),
            assets: Vec::new(),
        })
    }

    fn write_entry(
        &mut self,
        zip_path: &str,
        bytes: &[u8],
        compress: bool,
    ) -> Result<(), ConvertError> {
        let opts = if compress {
            deflated_opts()
        } else {
            stored_opts()
        };
        self.zip
            .start_file(zip_path, opts)
            .map_err(|e| zip_to_io(&e))?;
        self.zip.write_all(bytes)?;
        Ok(())
    }

    fn add_image_asset(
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
            let zip_path = format!("EPUB/{href}");
            self.write_entry(&zip_path, bytes, compress)?;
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
        let mut inner = self.zip.finish().map_err(|e| zip_to_io(&e))?;
        Ok(inner.stream_position()?)
    }
}

fn stored_opts() -> SimpleFileOptions {
    SimpleFileOptions::default().compression_method(CompressionMethod::Stored)
}

fn deflated_opts() -> SimpleFileOptions {
    SimpleFileOptions::default()
        .compression_method(CompressionMethod::Deflated)
        .compression_level(Some(6))
}

fn zip_to_io(err: &zip::result::ZipError) -> ConvertError {
    ConvertError::Io(std::io::Error::other(err.to_string()))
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
    let mut arena = parse_html(html_bytes);
    let (article, effective_base) = extract_and_sanitize(&mut arena, base_url, meta)?;

    let text_chars = arena.text_char_count(article);
    if text_chars < Limits::MIN_HTML_TEXT_CHARS {
        return Err(ConvertError::HtmlTooShort {
            chars: text_chars,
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

    // 1. Rasterize any remaining pure-vector inline <svg> drawings (outside <math>).
    let t_figs = std::time::Instant::now();
    process_inline_svgs(&mut arena, article, options, &mut archive, &mut stats)?;

    // 2. Fetch external figures concurrently via `fetcher`, decoding/encoding & streaming 1-at-a-time.
    process_external_figures(
        &mut arena,
        article,
        &effective_base,
        fetcher,
        options,
        &mut archive,
        &mut stats,
    )?;
    stats.figures_ms = t_figs.elapsed().as_millis() as u32;

    // 3. Render equations in parallel (`mathra` + `rayon` + 4-bit grayscale PNG / SVG / MathML).
    let t_math = std::time::Instant::now();
    process_math(&mut arena, article, options, &mut archive, &mut stats)?;
    stats.math_ms = t_math.elapsed().as_millis() as u32;

    // 4. Structural transforms, chapter splitting, footnotes, ID dedup, link rewriting, XHTML 5.
    let t_write = std::time::Instant::now();
    let chapters = transform_and_serialize(&mut arena, article, meta, source);
    stats.chapters = chapters.len();

    for ch in &chapters {
        let zip_path = format!("EPUB/{}", ch.file_name);
        archive.write_entry(&zip_path, ch.xhtml.as_bytes(), true)?;
    }

    let nav_xhtml = build_nav_xhtml(&chapters);
    archive.write_entry("EPUB/nav.xhtml", nav_xhtml.as_bytes(), true)?;

    let toc_ncx = build_toc_ncx(meta, &chapters);
    archive.write_entry("EPUB/toc.ncx", toc_ncx.as_bytes(), true)?;

    let content_opf = build_content_opf(meta, options.include_cover(), &chapters, &archive.assets);
    archive.write_entry("EPUB/content.opf", content_opf.as_bytes(), true)?;

    stats.epub_bytes = archive.finish()?;
    stats.write_ms = t_write.elapsed().as_millis() as u32;
    Ok(stats)
}

fn process_inline_svgs<W: Write + Seek>(
    arena: &mut Arena,
    article: NodeId,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let svgs: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|e| e.tag == "svg")
                && !arena.has_ancestor(id, |a| a.tag == "math")
        })
        .collect();

    for svg_id in svgs {
        if arena.parent(svg_id).is_none() {
            continue;
        }
        let svg_xml = arena.serialize_subtree_xml(svg_id);
        if let Ok(png_bytes) = inline_svg_to_gray4_png(&svg_xml, options.max_figure_width()) {
            let href = archive.add_image_asset("svg", "png", "image/png", &png_bytes, false)?;
            let mut attrs = vec![
                Attr {
                    name: "src".to_owned(),
                    value: href,
                },
                Attr {
                    name: "alt".to_owned(),
                    value: "figure".to_owned(),
                },
                Attr {
                    name: "class".to_owned(),
                    value: "figure-svg".to_owned(),
                },
            ];
            if let Some(elem_id) = arena
                .element(svg_id)
                .and_then(|e| e.attr("id"))
                .map(str::to_owned)
            {
                attrs.push(Attr {
                    name: "id".to_owned(),
                    value: elem_id,
                });
            }
            let img = arena.new_element("img", Ns::Html, attrs);
            arena.replace_with(svg_id, img);
            stats.figures_embedded += 1;
        } else {
            arena.remove_from_parent(svg_id);
            stats.figures_failed += 1;
        }
    }
    Ok(())
}

enum FigureOutcome {
    Embedded(String),
    Blocked,
    Failed,
}

struct FigureBatch {
    unique_urls: Vec<String>,
    node_refs: Vec<(NodeId, Option<usize>)>,
}

fn collect_external_figure_refs(
    arena: &Arena,
    article: NodeId,
    effective_base: &str,
) -> Result<FigureBatch, ConvertError> {
    let base_parsed = Url::parse(effective_base).ok();
    let imgs: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|e| {
                e.tag == "img"
                    && e.attr("src")
                        .is_some_and(|s| !s.is_empty() && !s.starts_with("images/"))
            })
        })
        .collect();

    let mut url_to_idx: HashMap<String, usize> = HashMap::new();
    let mut unique_urls: Vec<String> = Vec::new();
    let mut node_refs: Vec<(NodeId, Option<usize>)> = Vec::with_capacity(imgs.len());

    for img_id in imgs {
        let raw_src = arena
            .element(img_id)
            .and_then(|e| e.attr("src"))
            .unwrap_or("")
            .trim()
            .to_owned();
        if let Some(url) = resolve_figure_url(&raw_src, base_parsed.as_ref()) {
            let idx = if let Some(&existing) = url_to_idx.get(&url) {
                existing
            } else {
                let next = unique_urls.len();
                if next >= Limits::MAX_FIGURES_PER_PAPER {
                    return Err(ConvertError::TooManyFigures {
                        count: next + 1,
                        limit: Limits::MAX_FIGURES_PER_PAPER,
                    });
                }
                url_to_idx.insert(url.clone(), next);
                unique_urls.push(url);
                next
            };
            node_refs.push((img_id, Some(idx)));
        } else {
            node_refs.push((img_id, None));
        }
    }

    Ok(FigureBatch {
        unique_urls,
        node_refs,
    })
}

fn process_external_figures<W: Write + Seek>(
    arena: &mut Arena,
    article: NodeId,
    effective_base: &str,
    fetcher: &dyn FigureFetcher,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let FigureBatch {
        unique_urls,
        node_refs,
    } = collect_external_figure_refs(arena, article, effective_base)?;
    if node_refs.is_empty() {
        return Ok(());
    }

    let mut outcomes: Vec<FigureOutcome> = (0..unique_urls.len())
        .map(|_| FigureOutcome::Failed)
        .collect();
    let mut io_err: Option<ConvertError> = None;

    fetcher.fetch_streaming(&unique_urls, &mut |idx, res| {
        if io_err.is_some() || idx >= outcomes.len() {
            return;
        }
        outcomes[idx] = match res {
            Err(FigureFetchError::BlockedHost(_)) => FigureOutcome::Blocked,
            Err(FigureFetchError::Failed(_)) => FigureOutcome::Failed,
            Ok(raw_bytes) => {
                match encode_and_store_figure(&unique_urls[idx], &raw_bytes, options, archive) {
                    Ok(outcome) => outcome,
                    Err(e) => {
                        io_err = Some(e);
                        FigureOutcome::Failed
                    }
                }
            }
        };
    });

    if let Some(err) = io_err {
        return Err(err);
    }

    apply_figure_outcomes(arena, &node_refs, &outcomes, stats);
    Ok(())
}

fn encode_and_store_figure<W: Write + Seek>(
    url: &str,
    raw_bytes: &[u8],
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
) -> Result<FigureOutcome, ConvertError> {
    if raw_bytes.len() > Limits::MAX_FIGURE_BYTES {
        return Ok(FigureOutcome::Failed);
    }
    let is_svg_hint = url.to_ascii_lowercase().ends_with(".svg");
    let Ok(encoded) = encode_figure(
        raw_bytes,
        is_svg_hint,
        options.figure_color(),
        options.max_figure_width(),
    ) else {
        return Ok(FigureOutcome::Failed);
    };
    let href = archive.add_image_asset(
        "fig",
        encoded.ext,
        encoded.media_type,
        &encoded.bytes,
        false,
    )?;
    Ok(FigureOutcome::Embedded(href))
}

fn apply_figure_outcomes(
    arena: &mut Arena,
    node_refs: &[(NodeId, Option<usize>)],
    outcomes: &[FigureOutcome],
    stats: &mut ConvertStats,
) {
    for &(img_id, opt_idx) in node_refs {
        let outcome = opt_idx
            .and_then(|i| outcomes.get(i))
            .unwrap_or(&FigureOutcome::Failed);
        match outcome {
            FigureOutcome::Embedded(href) => {
                if let Some(el) = arena.element_mut(img_id) {
                    el.set_attr("src", href.clone());
                    el.remove_attr("height");
                    if el.attr("alt").is_none_or(|a| a.trim().is_empty()) {
                        el.set_attr("alt", "figure");
                    }
                }
                stats.figures_embedded += 1;
            }
            FigureOutcome::Blocked => {
                replace_with_placeholder(
                    arena,
                    img_id,
                    "figure-blocked",
                    "[external figure blocked]",
                );
                stats.figures_blocked += 1;
            }
            FigureOutcome::Failed => {
                replace_with_placeholder(arena, img_id, "figure-missing", "[figure unavailable]");
                stats.figures_failed += 1;
            }
        }
    }
}

fn resolve_figure_url(raw_src: &str, base: Option<&Url>) -> Option<String> {
    if let Ok(abs) = Url::parse(raw_src) {
        return matches!(abs.scheme(), "http" | "https").then(|| abs.into());
    }
    let joined = base?.join(raw_src).ok()?;
    matches!(joined.scheme(), "http" | "https").then(|| joined.into())
}

fn replace_with_placeholder(arena: &mut Arena, target: NodeId, class_name: &str, label: &str) {
    let span = arena.new_element(
        "span",
        Ns::Html,
        vec![Attr {
            name: "class".to_owned(),
            value: class_name.to_owned(),
        }],
    );
    let text_node = arena.new_text(label);
    arena.append_child(span, text_node);
    arena.replace_with(target, span);
}

enum EqOutcome {
    Asset {
        href: String,
        width_em: f32,
        height_em: f32,
        valign_em: f32,
        alt: String,
        display: bool,
    },
    Fallback(String),
}

struct UniqueMathJob {
    norm: MathJob,
    raw_alttext: String,
}

struct MathBatch {
    unique_jobs: Vec<UniqueMathJob>,
    node_refs: Vec<(NodeId, usize)>,
}

fn collect_unique_math_jobs(arena: &Arena, maths: &[NodeId]) -> Result<MathBatch, ConvertError> {
    let mut key_to_idx: HashMap<MathJob, usize> = HashMap::new();
    let mut unique_jobs: Vec<UniqueMathJob> = Vec::new();
    let mut node_refs: Vec<(NodeId, usize)> = Vec::with_capacity(maths.len());

    for &m_id in maths {
        let (alttext, display) = arena
            .element(m_id)
            .map(|e| {
                (
                    e.attr("alttext").unwrap_or("").to_owned(),
                    e.attr("display") == Some("block"),
                )
            })
            .unwrap_or_default();
        let mathml = arena.serialize_subtree_xml(m_id);
        let raw_job = MathJob {
            mathml,
            alttext: alttext.clone(),
            display,
        };
        let dedup = normalized_dedup_key(&raw_job);
        let idx = if let Some(&existing) = key_to_idx.get(&dedup) {
            existing
        } else {
            let next = unique_jobs.len();
            if next >= Limits::MAX_UNIQUE_EQUATIONS {
                return Err(ConvertError::TooManyEquations {
                    count: next + 1,
                    limit: Limits::MAX_UNIQUE_EQUATIONS,
                });
            }
            key_to_idx.insert(dedup.clone(), next);
            unique_jobs.push(UniqueMathJob {
                norm: dedup,
                raw_alttext: alttext,
            });
            next
        };
        node_refs.push((m_id, idx));
    }

    Ok(MathBatch {
        unique_jobs,
        node_refs,
    })
}

fn process_math<W: Write + Seek>(
    arena: &mut Arena,
    article: NodeId,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let maths: Vec<NodeId> = arena
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            arena.element(id).is_some_and(|e| e.tag == "math")
                && !arena.has_ancestor(id, |a| a.tag == "math")
        })
        .collect();

    if maths.is_empty() {
        return Ok(());
    }

    if options.math_format() == MathFormat::MathMl {
        for &m_id in &maths {
            if let Some(el) = arena.element_mut(m_id) {
                el.set_attr("xmlns", "http://www.w3.org/1998/Math/MathML");
            }
        }
        stats.math_rendered += maths.len();
        return Ok(());
    }

    let MathBatch {
        unique_jobs,
        node_refs,
    } = collect_unique_math_jobs(arena, &maths)?;
    let outcomes = materialize_equations(&unique_jobs, options, archive)?;

    apply_math_outcomes(arena, &node_refs, &outcomes, stats);
    Ok(())
}

fn apply_math_outcomes(
    arena: &mut Arena,
    node_refs: &[(NodeId, usize)],
    outcomes: &[EqOutcome],
    stats: &mut ConvertStats,
) {
    for &(m_id, idx) in node_refs {
        let Some(outcome) = outcomes.get(idx) else {
            continue;
        };
        match outcome {
            EqOutcome::Asset {
                href,
                width_em,
                height_em,
                valign_em,
                alt,
                display,
            } => {
                let cls = if *display {
                    "math display"
                } else {
                    "math inline"
                };
                let style = if *display {
                    format!("width:{width_em:.3}em")
                } else {
                    format!("height:{height_em:.3}em;vertical-align:{valign_em:.3}em")
                };
                let mut attrs = vec![
                    Attr {
                        name: "src".to_owned(),
                        value: href.clone(),
                    },
                    Attr {
                        name: "alt".to_owned(),
                        value: alt.clone(),
                    },
                    Attr {
                        name: "class".to_owned(),
                        value: cls.to_owned(),
                    },
                    Attr {
                        name: "style".to_owned(),
                        value: style,
                    },
                ];
                if let Some(elem_id) = arena
                    .element(m_id)
                    .and_then(|e| e.attr("id"))
                    .map(str::to_owned)
                {
                    attrs.push(Attr {
                        name: "id".to_owned(),
                        value: elem_id,
                    });
                }
                let img = arena.new_element("img", Ns::Html, attrs);
                arena.replace_with(m_id, img);
                stats.math_rendered += 1;
            }
            EqOutcome::Fallback(readable) => {
                replace_with_placeholder(arena, m_id, "math-fallback", readable);
                stats.math_failed += 1;
            }
        }
    }
}

struct RasterizedEq {
    width_em: f32,
    height_em: f32,
    valign_em: f32,
    speech: String,
    png_bytes: Vec<u8>,
}

fn materialize_equations<W: Write + Seek>(
    jobs: &[UniqueMathJob],
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
) -> Result<Vec<EqOutcome>, ConvertError> {
    let max_width = Some(options.eq_max_width_em());
    match options.math_format() {
        MathFormat::Png4Bit => {
            // Single fused rayon pass: mathra SVG layout -> immediate 4-bit PNG rasterization
            // reusing one usvg::Options per worker thread and dropping intermediate SVGs immediately.
            let rasterized: Vec<Result<RasterizedEq, String>> = jobs
                .par_iter()
                .map_init(safe_usvg_options, |opts, job| {
                    match render_normalized_svg(&job.norm, &job.raw_alttext, max_width) {
                        Ok(eq) => {
                            let w_px = (eq.width_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;
                            let h_px = (eq.height_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;
                            match svg_to_gray4_png_with_opts(
                                &eq.svg,
                                w_px,
                                h_px,
                                png::Compression::Balanced,
                                opts,
                            ) {
                                Ok(png_bytes) => Ok(RasterizedEq {
                                    width_em: eq.width_em,
                                    height_em: eq.height_em,
                                    valign_em: eq.valign_em,
                                    speech: eq.speech,
                                    png_bytes,
                                }),
                                Err(_) => Err(fallback_label(&job.norm, &job.raw_alttext)),
                            }
                        }
                        Err(fb) => Err(fb.readable_text),
                    }
                })
                .collect();

            let mut out = Vec::with_capacity(rasterized.len());
            for (res, job) in rasterized.into_iter().zip(jobs.iter()) {
                match res {
                    Ok(eq) => {
                        let href = archive.add_image_asset(
                            "eq",
                            "png",
                            "image/png",
                            &eq.png_bytes,
                            false,
                        )?;
                        out.push(EqOutcome::Asset {
                            href,
                            width_em: eq.width_em,
                            height_em: eq.height_em,
                            valign_em: eq.valign_em,
                            alt: eq_alt_text(&eq.speech, &job.raw_alttext),
                            display: job.norm.display,
                        });
                    }
                    Err(fb) => out.push(EqOutcome::Fallback(fb)),
                }
            }
            Ok(out)
        }
        MathFormat::Svg => {
            let raw_jobs: Vec<MathJob> = jobs.iter().map(|j| j.norm.clone()).collect();
            let rendered = render_equations_parallel(&raw_jobs, max_width);
            let mut out = Vec::with_capacity(rendered.len());
            for (res, job) in rendered.into_iter().zip(jobs.iter()) {
                match res {
                    Ok(eq) => {
                        let href = archive.add_image_asset(
                            "eq",
                            "svg",
                            "image/svg+xml",
                            eq.svg.as_bytes(),
                            true,
                        )?;
                        out.push(EqOutcome::Asset {
                            href,
                            width_em: eq.width_em,
                            height_em: eq.height_em,
                            valign_em: eq.valign_em,
                            alt: eq_alt_text(&eq.speech, &job.raw_alttext),
                            display: job.norm.display,
                        });
                    }
                    Err(fb) => out.push(EqOutcome::Fallback(fb.readable_text)),
                }
            }
            Ok(out)
        }
        MathFormat::MathMl => Ok(Vec::new()),
    }
}

fn fallback_label(norm: &MathJob, raw_alttext: &str) -> String {
    let trimmed = raw_alttext.trim();
    if trimmed.is_empty() {
        let n = norm.alttext.trim();
        if n.is_empty() {
            "[math]".to_owned()
        } else {
            n.to_owned()
        }
    } else {
        trimmed.to_owned()
    }
}

fn eq_alt_text(speech: &str, tex: &str) -> String {
    let raw = if !speech.trim().is_empty() {
        speech.trim()
    } else if !tex.trim().is_empty() {
        tex.trim()
    } else {
        "equation"
    };
    raw.chars().take(400).collect()
}

fn build_nav_xhtml(chapters: &[ChapterXhtml]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<!DOCTYPE html>\n");
    out.push_str("<html xmlns=\"http://www.w3.org/1999/xhtml\" xmlns:epub=\"http://www.idpf.org/2007/ops\" xml:lang=\"en\" lang=\"en\">\n");
    out.push_str("<head>\n<meta charset=\"UTF-8\"/>\n<title>Table of Contents</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"style/paper.css\"/>\n</head>\n<body>\n");
    out.push_str("<nav epub:type=\"toc\" id=\"toc\">\n<h1>Table of Contents</h1>\n<ol>\n");
    for ch in chapters {
        out.push_str("  <li><a href=\"");
        push_xml_attr(&mut out, &ch.file_name);
        out.push_str("\">");
        let label = if ch.title.trim().is_empty() {
            "Section"
        } else {
            ch.title.as_str()
        };
        push_xml_text(&mut out, label);
        out.push_str("</a></li>\n");
    }
    out.push_str("</ol>\n</nav>\n</body>\n</html>\n");
    out
}

fn build_toc_ncx(meta: &PaperMeta, chapters: &[ChapterXhtml]) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<ncx xmlns=\"http://www.daisy.org/z3986/2005/ncx/\" version=\"2005-1\">\n");
    out.push_str("<head>\n  <meta name=\"dtb:uid\" content=\"arxiv:");
    push_xml_attr(&mut out, meta.arxiv_id.as_str());
    out.push_str("\"/>\n  <meta name=\"dtb:depth\" content=\"1\"/>\n  <meta name=\"dtb:totalPageCount\" content=\"0\"/>\n  <meta name=\"dtb:maxPageNumber\" content=\"0\"/>\n</head>\n");
    out.push_str("<docTitle><text>");
    push_xml_text(&mut out, &meta.title);
    out.push_str("</text></docTitle>\n<navMap>\n");
    for (idx, ch) in chapters.iter().enumerate() {
        let order = idx + 1;
        let _ = write!(
            out,
            "  <navPoint id=\"np-{order}\" playOrder=\"{order}\"><navLabel><text>"
        );
        let label = if ch.title.trim().is_empty() {
            "Section"
        } else {
            ch.title.as_str()
        };
        push_xml_text(&mut out, label);
        out.push_str("</text></navLabel><content src=\"");
        push_xml_attr(&mut out, &ch.file_name);
        out.push_str("\"/></navPoint>\n");
    }
    out.push_str("</navMap>\n</ncx>\n");
    out
}

fn build_content_opf(
    meta: &PaperMeta,
    include_cover: bool,
    chapters: &[ChapterXhtml],
    assets: &[ManifestAsset],
) -> String {
    let mut out = String::with_capacity(4096);
    out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    out.push_str("<package xmlns=\"http://www.idpf.org/2007/opf\" version=\"3.0\" unique-identifier=\"bookid\">\n");
    write_opf_metadata(&mut out, meta, include_cover);
    out.push_str("<manifest>\n");
    out.push_str("  <item id=\"nav\" href=\"nav.xhtml\" media-type=\"application/xhtml+xml\" properties=\"nav\"/>\n");
    out.push_str("  <item id=\"ncx\" href=\"toc.ncx\" media-type=\"application/x-dtbncx+xml\"/>\n");
    out.push_str("  <item id=\"style\" href=\"style/paper.css\" media-type=\"text/css\"/>\n");

    if include_cover {
        out.push_str("  <item id=\"cover-img\" href=\"images/cover.png\" media-type=\"image/png\" properties=\"cover-image\"/>\n");
        out.push_str(
            "  <item id=\"cover\" href=\"cover.xhtml\" media-type=\"application/xhtml+xml\"/>\n",
        );
    }

    for (idx, ch) in chapters.iter().enumerate() {
        let mut props: Vec<&str> = Vec::new();
        if ch.has_mathml {
            props.push("mathml");
        }
        if ch.has_svg {
            props.push("svg");
        }
        let _ = write!(out, "  <item id=\"ch{idx}\" href=\"");
        push_xml_attr(&mut out, &ch.file_name);
        out.push_str("\" media-type=\"application/xhtml+xml\"");
        if !props.is_empty() {
            let _ = write!(out, " properties=\"{}\"", props.join(" "));
        }
        out.push_str("/>\n");
    }

    for asset in assets {
        let _ = write!(out, "  <item id=\"{}\" href=\"", asset.id);
        push_xml_attr(&mut out, &asset.href);
        let _ = writeln!(out, "\" media-type=\"{}\"/>", asset.media_type);
    }

    out.push_str("</manifest>\n<spine toc=\"ncx\">\n");
    if include_cover {
        out.push_str("  <itemref idref=\"cover\"/>\n");
    }
    out.push_str("  <itemref idref=\"nav\"/>\n");
    for idx in 0..chapters.len() {
        let _ = writeln!(out, "  <itemref idref=\"ch{idx}\"/>");
    }
    out.push_str("</spine>\n</package>\n");
    out
}

fn write_opf_metadata(out: &mut String, meta: &PaperMeta, include_cover: bool) {
    out.push_str("<metadata xmlns:dc=\"http://purl.org/dc/elements/1.1/\">\n");

    out.push_str("  <dc:identifier id=\"bookid\">arxiv:");
    push_xml_text(out, meta.arxiv_id.as_str());
    out.push_str("</dc:identifier>\n");

    out.push_str("  <dc:title>");
    let title = if meta.title.trim().is_empty() {
        meta.arxiv_id.as_str()
    } else {
        meta.title.as_str()
    };
    push_xml_text(out, title);
    out.push_str("</dc:title>\n");
    out.push_str("  <dc:language>en</dc:language>\n");

    for author in &meta.authors {
        if !author.trim().is_empty() {
            out.push_str("  <dc:creator>");
            push_xml_text(out, author.trim());
            out.push_str("</dc:creator>\n");
        }
    }
    if !meta.abstract_text.trim().is_empty() {
        out.push_str("  <dc:description>");
        push_xml_text(out, meta.abstract_text.trim());
        out.push_str("</dc:description>\n");
    }
    if let Some(iso_date) = meta.published.as_deref().and_then(valid_iso_date) {
        out.push_str("  <dc:date>");
        push_xml_text(out, iso_date);
        out.push_str("</dc:date>\n");
    }
    out.push_str("  <dc:source>");
    push_xml_text(out, &meta.arxiv_id.abs_url());
    out.push_str("</dc:source>\n");
    out.push_str("  <dc:publisher>arXiv</dc:publisher>\n");
    if let Some(cat) = meta
        .primary_category
        .as_deref()
        .filter(|c| !c.trim().is_empty())
    {
        out.push_str("  <dc:subject>");
        push_xml_text(out, cat.trim());
        out.push_str("</dc:subject>\n");
    }

    let modified = meta
        .published
        .as_deref()
        .and_then(valid_iso_date)
        .map_or_else(
            || "2025-01-01T00:00:00Z".to_owned(),
            |d| format!("{d}T00:00:00Z"),
        );
    let _ = writeln!(
        out,
        "  <meta property=\"dcterms:modified\">{modified}</meta>"
    );
    out.push_str("  <meta name=\"generator\" content=\"arxiv2pb 0.2.0\"/>\n");
    if include_cover {
        out.push_str("  <meta name=\"cover\" content=\"cover-img\"/>\n");
    }
    out.push_str("</metadata>\n");
}

fn valid_iso_date(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let b = s.as_bytes();
    if b.len() >= 10
        && b[0..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
    {
        return Some(&s[..10]);
    }
    None
}

fn fnv1a_64_hex(prefix: &[u8], data: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in prefix.iter().chain(std::iter::once(&0xFFu8)).chain(data) {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}
