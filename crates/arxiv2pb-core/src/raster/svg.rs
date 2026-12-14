//! Embedded OFL font database and SSRF/LFI-proof `usvg`/`resvg` SVG rasterizer.

use std::sync::{Arc, OnceLock};

use resvg::{tiny_skia, usvg};

use crate::model::Limits;

use super::png4::encode_pixmap_gray4_png;
use super::{RasterError, check_dimensions};

const FONT_SANS_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Regular.ttf");
const FONT_SANS_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Bold.ttf");
const FONT_SERIF_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Regular.ttf");
const FONT_SERIF_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Bold.ttf");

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

/// Returns the shared embedded OFL font database (initialized once via `OnceLock`).
#[must_use]
pub fn shared_fontdb() -> &'static usvg::fontdb::Database {
    FONTDB.get_or_init(shared_fontdb_arc)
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
    let prefix: Vec<u8> = bytes
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .take(256)
        .copied()
        .collect();
    let Ok(text) = std::str::from_utf8(&prefix) else {
        return false;
    };
    let lower = text.to_ascii_lowercase();
    lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg"))
}

pub(crate) fn render_svg_to_pixmap(
    svg_bytes: &[u8],
    explicit_size: Option<(u32, u32)>,
    max_width: u32,
) -> Result<tiny_skia::Pixmap, RasterError> {
    let opts = safe_usvg_options();
    render_svg_to_pixmap_with_opts(svg_bytes, explicit_size, max_width, &opts)
}

fn render_svg_to_pixmap_with_opts(
    svg_bytes: &[u8],
    explicit_size: Option<(u32, u32)>,
    max_width: u32,
    opts: &usvg::Options<'_>,
) -> Result<tiny_skia::Pixmap, RasterError> {
    let tree =
        usvg::Tree::from_data(svg_bytes, opts).map_err(|e| RasterError::SvgParse(e.to_string()))?;
    let (src_w, src_h) = (tree.size().width(), tree.size().height());
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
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

    let mut pixmap =
        tiny_skia::Pixmap::new(target_w, target_h).ok_or(RasterError::InvalidDimensions {
            width: target_w,
            height: target_h,
        })?;
    pixmap.fill(tiny_skia::Color::WHITE);
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(target_w as f32 / src_w, target_h as f32 / src_h),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}
