//! Embedded OFL font database and SSRF/LFI-proof `usvg`/`resvg` SVG rasterizer.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};

use crate::model::Limits;

use super::png4::encode_pixmap_gray4_png;
use super::{RasterError, check_dimensions};

const FONT_SANS_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Regular.ttf");
const FONT_SANS_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Bold.ttf");
const FONT_SERIF_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Regular.ttf");
const FONT_SERIF_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Bold.ttf");
const MAX_SVG_NODES: u32 = 50_000;
const MAX_USE_EXPANDED: usize = 50_000;

static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

fn shared_fontdb_arc() -> Arc<usvg::fontdb::Database> {
    Arc::clone(FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        for font in [
            FONT_SANS_REGULAR,
            FONT_SANS_BOLD,
            FONT_SERIF_REGULAR,
            FONT_SERIF_BOLD,
        ] {
            db.load_font_data(font.to_vec());
        }
        db.set_sans_serif_family("ArxivSans");
        db.set_serif_family("ArxivSerif");
        db.set_monospace_family("ArxivSans");
        db.set_cursive_family("ArxivSerif");
        db.set_fantasy_family("ArxivSans");
        Arc::new(db)
    }))
}

/// Builds SSRF/LFI-proof `usvg::Options` (zero disk/network `<image href>` access, embedded fonts).
pub(crate) fn safe_usvg_options() -> usvg::Options<'static> {
    usvg::Options {
        resources_dir: None,
        font_family: "ArxivSans".to_owned(),
        fontdb: shared_fontdb_arc(),
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    }
}

/// Rasterizes an SVG string directly to an exact-size 4-bit grayscale PNG on a white background.
pub fn svg_to_gray4_png(svg: &str, width_px: u32, height_px: u32) -> Result<Vec<u8>, RasterError> {
    let opts = safe_usvg_options();
    svg_to_gray4_png_with_opts(svg, width_px, height_px, png::Compression::Balanced, &opts)
}

pub(crate) fn svg_to_gray4_png_with_opts(
    svg: &str,
    width_px: u32,
    height_px: u32,
    compression: png::Compression,
    opts: &usvg::Options<'_>,
) -> Result<Vec<u8>, RasterError> {
    let pixmap = render_svg_to_pixmap_with_opts(
        svg.as_bytes(),
        Some((width_px, height_px)),
        u32::MAX,
        opts,
    )?;
    encode_pixmap_gray4_png(&pixmap, compression)
}

/// Rasterizes an inline SVG figure to 4-bit grayscale PNG (2x scale capped at `max_width`).
pub fn inline_svg_to_gray4_png(svg: &str, max_width: u32) -> Result<Vec<u8>, RasterError> {
    let pixmap = render_svg_to_pixmap(svg.as_bytes(), None, max_width)?;
    encode_pixmap_gray4_png(&pixmap, png::Compression::Balanced)
}

pub(crate) fn looks_like_svg(bytes: &[u8]) -> bool {
    let stripped = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(bytes);
    let prefix = &stripped[..stripped.len().min(4096)];
    let lower = String::from_utf8_lossy(prefix).to_ascii_lowercase();
    let trimmed = lower.trim_start();
    trimmed.starts_with("<svg") || (trimmed.starts_with("<?xml") && trimmed.contains("<svg"))
}

pub(crate) fn render_svg_to_pixmap(
    svg_bytes: &[u8],
    explicit_size: Option<(u32, u32)>,
    max_width: u32,
) -> Result<tiny_skia::Pixmap, RasterError> {
    let opts = safe_usvg_options();
    render_svg_to_pixmap_with_opts(svg_bytes, explicit_size, max_width, &opts)
}

fn parse_safe_svg(svg_bytes: &[u8], opts: &usvg::Options<'_>) -> Result<usvg::Tree, RasterError> {
    // Reject SVGZ (gzip magic) before usvg can invoke unbounded GzDecoder::read_to_end.
    if svg_bytes.starts_with(&[0x1f, 0x8b]) {
        return Err(RasterError::SvgParse("compressed SVGZ rejected".to_owned()));
    }
    let text = std::str::from_utf8(svg_bytes)
        .map_err(|e| RasterError::SvgParse(format!("invalid UTF-8: {e}")))?;
    let xml_opts = roxmltree::ParsingOptions {
        allow_dtd: false,
        nodes_limit: MAX_SVG_NODES,
    };
    let doc = roxmltree::Document::parse_with_options(text, xml_opts)
        .map_err(|e| RasterError::SvgParse(e.to_string()))?;
    validate_svg_doc(&doc)?;
    usvg::Tree::from_xmltree(&doc, opts).map_err(|e| RasterError::SvgParse(e.to_string()))
}

fn validate_svg_doc(doc: &roxmltree::Document<'_>) -> Result<(), RasterError> {
    let mut id_nodes = HashMap::new();
    for node in doc.descendants().filter(roxmltree::Node::is_element) {
        match node.tag_name().name() {
            "feTurbulence" | "feConvolveMatrix" => {
                return Err(RasterError::SvgParse(
                    "expensive SVG filter primitive rejected".to_owned(),
                ));
            }
            _ => {}
        }
        if let Some(id) = node.attribute("id") {
            id_nodes.insert(id, node);
        }
    }
    let mut memo = HashMap::new();
    let total = expand_cost(doc.root_element(), &id_nodes, &mut memo, 0)?;
    if total > MAX_USE_EXPANDED {
        return Err(RasterError::SvgParse(
            "SVG <use> expansion limit exceeded".to_owned(),
        ));
    }
    Ok(())
}

fn expand_cost<'a, 'input>(
    node: roxmltree::Node<'a, 'input>,
    id_nodes: &HashMap<&'a str, roxmltree::Node<'a, 'input>>,
    memo: &mut HashMap<roxmltree::NodeId, usize>,
    depth: usize,
) -> Result<usize, RasterError> {
    if depth > 64 {
        return Err(RasterError::SvgParse(
            "SVG nesting depth limit exceeded".to_owned(),
        ));
    }
    if let Some(&cached) = memo.get(&node.id()) {
        return Ok(cached);
    }
    let mut cost = 1usize;
    if node.tag_name().name() == "use"
        && let Some(href) = node
            .attribute("href")
            .or_else(|| node.attribute(("http://www.w3.org/1999/xlink", "href")))
        && let Some(target_id) = href.trim().strip_prefix('#')
        && let Some(&target) = id_nodes.get(target_id)
    {
        cost = cost.saturating_add(expand_cost(target, id_nodes, memo, depth + 1)?);
    }
    for child in node.children().filter(roxmltree::Node::is_element) {
        cost = cost.saturating_add(expand_cost(child, id_nodes, memo, depth + 1)?);
        if cost > MAX_USE_EXPANDED {
            return Err(RasterError::SvgParse(
                "SVG <use> expansion limit exceeded".to_owned(),
            ));
        }
    }
    memo.insert(node.id(), cost);
    Ok(cost)
}

pub(crate) fn render_svg_to_pixmap_with_opts(
    svg_bytes: &[u8],
    explicit_size: Option<(u32, u32)>,
    max_width: u32,
    opts: &usvg::Options<'_>,
) -> Result<tiny_skia::Pixmap, RasterError> {
    if max_width == 0 && explicit_size.is_none() {
        return Err(RasterError::InvalidDimensions {
            width: 0,
            height: 0,
        });
    }
    let tree = parse_safe_svg(svg_bytes, opts)?;
    let (src_w, src_h) = (tree.size().width(), tree.size().height());
    if !src_w.is_finite() || !src_h.is_finite() || src_w < 1e-3 || src_h < 1e-3 {
        return Err(RasterError::InvalidDimensions {
            width: 0,
            height: 0,
        });
    }
    let (target_w, target_h) = explicit_size.unwrap_or_else(|| {
        let mut scale = (2.0f32).min(max_width as f32 / src_w);
        let est_px = f64::from(src_w * scale) * f64::from(src_h * scale);
        if est_px > Limits::MAX_DECODE_PIXELS as f64 {
            scale *= ((Limits::MAX_DECODE_PIXELS as f64) / est_px).sqrt() as f32;
        }
        (
            (src_w * scale).ceil().max(1.0) as u32,
            (src_h * scale).ceil().max(1.0) as u32,
        )
    });
    check_dimensions(target_w, target_h)?;
    let (sx, sy) = (target_w as f32 / src_w, target_h as f32 / src_h);
    if !sx.is_finite() || !sy.is_finite() {
        return Err(RasterError::InvalidDimensions {
            width: target_w,
            height: target_h,
        });
    }
    let mut pixmap =
        tiny_skia::Pixmap::new(target_w, target_h).ok_or(RasterError::InvalidDimensions {
            width: target_w,
            height: target_h,
        })?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}
