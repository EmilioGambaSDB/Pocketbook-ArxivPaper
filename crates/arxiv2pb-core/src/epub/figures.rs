//! Inline SVG and 1-at-a-time streaming external figure materialization for EPUB archives.

use std::collections::HashMap;
use std::io::{Seek, Write};

use url::Url;

use crate::dom::{Dom, NodeId};
use crate::model::{ConvertError, ConvertOptions, ConvertStats, Limits};
use crate::raster::{encode_figure, inline_svg_to_gray4_png};

use super::{EpubArchive, FigureFetchError, FigureFetcher};

enum FigureOutcome {
    Embedded(String),
    Blocked,
    Failed,
}

struct FigureBatch {
    unique_urls: Vec<String>,
    node_refs: Vec<(NodeId, Option<usize>)>,
}

pub(crate) fn process_inline_svgs<W: Write + Seek>(
    dom: &mut Dom,
    article: NodeId,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let svgs: Vec<NodeId> = dom
        .descendants(article)
        .into_iter()
        .filter(|&id| {
            dom.element(id).is_some_and(|e| e.tag == "svg")
                && !dom.has_ancestor(id, |a| a.tag == "math")
        })
        .collect();

    for svg_id in svgs {
        if dom.parent(svg_id).is_none() {
            continue;
        }
        let svg_xml = dom.serialize_subtree_xml(svg_id);
        let Ok(png_bytes) = inline_svg_to_gray4_png(&svg_xml, options.max_figure_width()) else {
            dom.remove(svg_id);
            stats.figures_failed += 1;
            continue;
        };
        let href = archive.add_image_asset("svg", "png", "image/png", &png_bytes, false)?;
        let elem_id = dom
            .element(svg_id)
            .and_then(|e| e.attr("id"))
            .map(str::to_owned);
        let img = dom.el(
            "img",
            [
                ("src", href),
                ("alt", "figure".to_owned()),
                ("class", "figure-svg".to_owned()),
            ],
        );
        if let Some(eid) = elem_id
            && let Some(el) = dom.element_mut(img)
        {
            el.set_attr("id", eid);
        }
        dom.replace(svg_id, img);
        stats.figures_embedded += 1;
    }
    Ok(())
}

pub(crate) fn process_external_figures<W: Write + Seek>(
    dom: &mut Dom,
    article: NodeId,
    effective_base: &str,
    fetcher: &dyn FigureFetcher,
    options: &ConvertOptions,
    archive: &mut EpubArchive<W>,
    stats: &mut ConvertStats,
) -> Result<(), ConvertError> {
    let batch = collect_external_figure_refs(dom, article, effective_base)?;
    if batch.node_refs.is_empty() {
        return Ok(());
    }

    // Stream, encode, and write figures strictly 1-at-a-time to keep peak RSS <= 35 MiB.
    let mut outcomes = (0..batch.unique_urls.len())
        .map(|_| FigureOutcome::Failed)
        .collect::<Vec<_>>();
    let mut io_err: Option<ConvertError> = None;

    fetcher.fetch_streaming(&batch.unique_urls, &mut |idx, res| {
        if io_err.is_some() || idx >= outcomes.len() {
            return;
        }
        outcomes[idx] = match res {
            Err(FigureFetchError::BlockedHost(_)) => FigureOutcome::Blocked,
            Err(FigureFetchError::Failed(_)) => FigureOutcome::Failed,
            Ok(raw) => {
                match encode_and_store_figure(&batch.unique_urls[idx], &raw, options, archive) {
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
    apply_figure_outcomes(dom, &batch.node_refs, &outcomes, stats);
    Ok(())
}

fn collect_external_figure_refs(
    dom: &Dom,
    article: NodeId,
    effective_base: &str,
) -> Result<FigureBatch, ConvertError> {
    let base_parsed = Url::parse(effective_base).ok();
    let mut url_to_idx: HashMap<String, usize> = HashMap::new();
    let mut unique_urls: Vec<String> = Vec::new();
    let mut node_refs: Vec<(NodeId, Option<usize>)> = Vec::new();

    for img_id in dom.descendants(article) {
        let Some(raw_src) = dom
            .element(img_id)
            .filter(|e| e.tag == "img")
            .and_then(|e| e.attr("src"))
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.starts_with("images/"))
        else {
            continue;
        };
        let Some(url) = resolve_figure_url(raw_src, base_parsed.as_ref()) else {
            node_refs.push((img_id, None));
            continue;
        };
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
    }
    Ok(FigureBatch {
        unique_urls,
        node_refs,
    })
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
    let is_svg = url.to_ascii_lowercase().ends_with(".svg");
    let Ok(enc) = encode_figure(
        raw_bytes,
        is_svg,
        options.figure_color(),
        options.max_figure_width(),
    ) else {
        return Ok(FigureOutcome::Failed);
    };
    let href = archive.add_image_asset("fig", enc.ext, enc.media_type, &enc.bytes, false)?;
    Ok(FigureOutcome::Embedded(href))
}

fn apply_figure_outcomes(
    dom: &mut Dom,
    node_refs: &[(NodeId, Option<usize>)],
    outcomes: &[FigureOutcome],
    stats: &mut ConvertStats,
) {
    for &(img_id, opt_idx) in node_refs {
        match opt_idx
            .and_then(|i| outcomes.get(i))
            .unwrap_or(&FigureOutcome::Failed)
        {
            FigureOutcome::Embedded(href) => {
                if let Some(el) = dom.element_mut(img_id) {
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
                    dom,
                    img_id,
                    "figure-blocked",
                    "[external figure blocked]",
                );
                stats.figures_blocked += 1;
            }
            FigureOutcome::Failed => {
                replace_with_placeholder(dom, img_id, "figure-missing", "[figure unavailable]");
                stats.figures_failed += 1;
            }
        }
    }
}

fn resolve_figure_url(raw_src: &str, base: Option<&Url>) -> Option<String> {
    let parsed = Url::parse(raw_src)
        .ok()
        .or_else(|| base?.join(raw_src).ok())?;
    matches!(parsed.scheme(), "http" | "https").then(|| parsed.into())
}

pub(crate) fn replace_with_placeholder(dom: &mut Dom, target: NodeId, class: &str, label: &str) {
    let span = dom.el_text("span", [("class", class)], label);
    dom.replace(target, span);
}
