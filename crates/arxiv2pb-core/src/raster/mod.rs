//! Unified SSRF-proof `resvg`/`tiny-skia` 4-bit grayscale PNG rasterizer, smart figure encoder,
//! and embedded OFL font database.

pub mod cover;

use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageReader, Luma, Rgb, RgbImage};
use resvg::{tiny_skia, usvg};
use thiserror::Error;

use crate::model::{FigureColor, Limits};

pub use cover::make_cover_png;

const FONT_SANS_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Regular.ttf");
const FONT_SANS_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSans-Bold.ttf");
const FONT_SERIF_REGULAR: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Regular.ttf");
const FONT_SERIF_BOLD: &[u8] = include_bytes!("../../../../assets/fonts/ArxivSerif-Bold.ttf");

static FONTDB: OnceLock<Arc<usvg::fontdb::Database>> = OnceLock::new();

#[derive(Debug, Error)]
pub enum RasterError {
    #[error("SVG parse error: {0}")]
    SvgParse(String),
    #[error("invalid raster dimensions ({width}x{height})")]
    InvalidDimensions { width: u32, height: u32 },
    #[error("image exceeds maximum decoded pixel cap ({pixels} > {limit} pixels)")]
    ImageTooLarge { pixels: u64, limit: u64 },
    #[error("image decode error: {0}")]
    Decode(String),
    #[error("image encode error: {0}")]
    Encode(String),
}

/// Encoded image payload ready to stream directly into an EPUB archive.
#[derive(Debug, Clone)]
pub struct EncodedImage {
    pub bytes: Vec<u8>,
    pub ext: &'static str,
    pub media_type: &'static str,
}

fn shared_fontdb_arc() -> Arc<usvg::fontdb::Database> {
    Arc::clone(FONTDB.get_or_init(|| {
        let mut db = usvg::fontdb::Database::new();
        db.load_font_data(FONT_SANS_REGULAR.to_vec());
        db.load_font_data(FONT_SANS_BOLD.to_vec());
        db.load_font_data(FONT_SERIF_REGULAR.to_vec());
        db.load_font_data(FONT_SERIF_BOLD.to_vec());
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

/// Builds SSRF/LFI-proof `usvg::Options`:
/// - `resources_dir: None`
/// - empty `image_href_resolver` (never touches filesystem or network for `<image href>`)
/// - shared embedded OFL `fontdb` (zero OS font scanning)
fn safe_usvg_options() -> usvg::Options<'static> {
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
    svg_to_gray4_png_with_compression(svg, width_px, height_px, png::Compression::Balanced)
}

pub(crate) fn svg_to_gray4_png_with_compression(
    svg: &str,
    width_px: u32,
    height_px: u32,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let pixmap = render_svg_to_pixmap(svg.as_bytes(), Some((width_px, height_px)), u32::MAX)?;
    encode_pixmap_gray4_png(&pixmap, compression)
}

/// Rasterizes an inline or external SVG figure to 4-bit grayscale PNG (scaled up 2x for crisp
/// 300 PPI e-ink, capped at `max_width` and `Limits::MAX_DECODE_PIXELS`).
pub fn inline_svg_to_gray4_png(svg: &str, max_width: u32) -> Result<Vec<u8>, RasterError> {
    let pixmap = render_svg_to_pixmap(svg.as_bytes(), None, max_width)?;
    encode_pixmap_gray4_png(&pixmap, png::Compression::Balanced)
}

/// Encodes a downloaded paper figure (SVG, PNG, JPEG, GIF, or WebP) respecting pixel/dimension
/// caps and e-ink-native smart grayscale encoding (4-bit PNG for diagrams, grayscale JPEG q=82
/// for photographs/continuous-tone figures).
pub fn encode_figure(
    raw_bytes: &[u8],
    is_svg_hint: bool,
    color: FigureColor,
    max_width: u32,
) -> Result<EncodedImage, RasterError> {
    if is_svg_hint || looks_like_svg(raw_bytes) {
        let pixmap = render_svg_to_pixmap(raw_bytes, None, max_width)?;
        return match color {
            FigureColor::Grayscale => Ok(EncodedImage {
                bytes: encode_pixmap_gray4_png(&pixmap, png::Compression::Balanced)?,
                ext: "png",
                media_type: "image/png",
            }),
            FigureColor::Color => Ok(EncodedImage {
                bytes: encode_pixmap_rgb_png(&pixmap)?,
                ext: "png",
                media_type: "image/png",
            }),
        };
    }

    // 1. Inspect dimensions from header BEFORE allocating pixel buffers (blocks decompression bombs).
    let dim_reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    let (w, h) = dim_reader
        .into_dimensions()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    if w == 0 || h == 0 {
        return Err(RasterError::InvalidDimensions {
            width: w,
            height: h,
        });
    }
    let pixels = u64::from(w).saturating_mul(u64::from(h));
    if pixels > Limits::MAX_DECODE_PIXELS {
        return Err(RasterError::ImageTooLarge {
            pixels,
            limit: Limits::MAX_DECODE_PIXELS,
        });
    }

    // 2. Decode with strict image::Limits defense-in-depth.
    let mut reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);

    let decoded = reader
        .decode()
        .map_err(|e| RasterError::Decode(e.to_string()))?;

    // Composite alpha onto white background so transparent plots never turn black.
    let rgb = flatten_onto_white(&decoded);
    drop(decoded);

    let resized = if rgb.width() > max_width {
        let new_h = ((u64::from(rgb.height()) * u64::from(max_width)) / u64::from(rgb.width()))
            .max(1) as u32;
        image::imageops::resize(&rgb, max_width, new_h, FilterType::Lanczos3)
    } else {
        rgb
    };

    match color {
        FigureColor::Color => encode_color_rgb(&resized),
        FigureColor::Grayscale => {
            let gray = rgb_to_luma8(&resized);
            if is_diagram_like(&gray) {
                Ok(EncodedImage {
                    bytes: encode_luma8_gray4_png(&gray, png::Compression::Balanced)?,
                    ext: "png",
                    media_type: "image/png",
                })
            } else {
                Ok(EncodedImage {
                    bytes: encode_luma8_jpeg(&gray, 82)?,
                    ext: "jpg",
                    media_type: "image/jpeg",
                })
            }
        }
    }
}

fn looks_like_svg(bytes: &[u8]) -> bool {
    let trimmed = bytes
        .iter()
        .skip_while(|b| b.is_ascii_whitespace())
        .copied()
        .take(256)
        .collect::<Vec<u8>>();
    let Ok(prefix) = std::str::from_utf8(&trimmed) else {
        return false;
    };
    let lower = prefix.to_ascii_lowercase();
    lower.starts_with("<svg") || (lower.starts_with("<?xml") && lower.contains("<svg"))
}

fn render_svg_to_pixmap(
    svg_bytes: &[u8],
    explicit_size: Option<(u32, u32)>,
    max_width: u32,
) -> Result<tiny_skia::Pixmap, RasterError> {
    let opts = safe_usvg_options();
    let tree = usvg::Tree::from_data(svg_bytes, &opts)
        .map_err(|e| RasterError::SvgParse(e.to_string()))?;
    let src_size = tree.size();
    let src_w = src_size.width();
    let src_h = src_size.height();
    if !src_w.is_finite() || !src_h.is_finite() || src_w <= 0.0 || src_h <= 0.0 {
        return Err(RasterError::InvalidDimensions {
            width: 0,
            height: 0,
        });
    }

    let (target_w, target_h) = if let Some((w, h)) = explicit_size {
        (w, h)
    } else {
        // Render at 2x natural SVG size for crisp 300 PPI e-ink, clamped to max_width & pixel cap.
        let mut scale = 2.0f32;
        if src_w * scale > max_width as f32 {
            scale = (max_width as f32) / src_w;
        }
        let est_pixels = f64::from(src_w * scale) * f64::from(src_h * scale);
        if est_pixels > Limits::MAX_DECODE_PIXELS as f64 {
            let shrink = ((Limits::MAX_DECODE_PIXELS as f64) / est_pixels).sqrt() as f32;
            scale *= shrink;
        }
        let w = (src_w * scale).ceil().max(1.0) as u32;
        let h = (src_h * scale).ceil().max(1.0) as u32;
        (w, h)
    };

    if target_w == 0 || target_h == 0 {
        return Err(RasterError::InvalidDimensions {
            width: target_w,
            height: target_h,
        });
    }
    let pixels = u64::from(target_w).saturating_mul(u64::from(target_h));
    if pixels > Limits::MAX_DECODE_PIXELS {
        return Err(RasterError::ImageTooLarge {
            pixels,
            limit: Limits::MAX_DECODE_PIXELS,
        });
    }

    let mut pixmap =
        tiny_skia::Pixmap::new(target_w, target_h).ok_or(RasterError::InvalidDimensions {
            width: target_w,
            height: target_h,
        })?;
    pixmap.fill(tiny_skia::Color::WHITE);

    let sx = target_w as f32 / src_w;
    let sy = target_h as f32 / src_h;
    resvg::render(
        &tree,
        tiny_skia::Transform::from_scale(sx, sy),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap)
}

fn flatten_onto_white(img: &DynamicImage) -> RgbImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => rgb.clone(),
        DynamicImage::ImageLuma8(gray) => {
            let (width, height) = gray.dimensions();
            let mut out = RgbImage::new(width, height);
            for (dst, src) in out.pixels_mut().zip(gray.pixels()) {
                let v = src.0[0];
                *dst = Rgb([v, v, v]);
            }
            out
        }
        other => {
            let rgba = other.to_rgba8();
            let (width, height) = rgba.dimensions();
            let mut out = RgbImage::new(width, height);
            for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
                let [red, green, blue, alpha] = src.0;
                if alpha == 255 {
                    *dst = Rgb([red, green, blue]);
                } else {
                    let a16 = u16::from(alpha);
                    let inv = 255u16 - a16;
                    let cr = ((u16::from(red) * a16 + 255 * inv + 127) / 255) as u8;
                    let cg = ((u16::from(green) * a16 + 255 * inv + 127) / 255) as u8;
                    let cb = ((u16::from(blue) * a16 + 255 * inv + 127) / 255) as u8;
                    *dst = Rgb([cr, cg, cb]);
                }
            }
            out
        }
    }
}

#[inline]
const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    // Rec.709 integer luminance approximation (0.2126 R + 0.7152 G + 0.0722 B).
    ((54u32 * (r as u32) + 183u32 * (g as u32) + 19u32 * (b as u32) + 128) >> 8) as u8
}

#[inline]
const fn luma8_to_nibble(y: u8) -> u8 {
    (((y as u16) * 15 + 127) / 255) as u8
}

fn rgb_to_luma8(rgb: &RgbImage) -> GrayImage {
    let (width, height) = rgb.dimensions();
    let mut out = GrayImage::new(width, height);
    for (dst, src) in out.pixels_mut().zip(rgb.pixels()) {
        let [red, green, blue] = src.0;
        *dst = Luma([rgb_to_luma(red, green, blue)]);
    }
    out
}

/// Heuristic distinguishing line-art/diagrams/plots from continuous-tone photographs/heatmaps:
/// diagrams have few distinct gray values or a high proportion of flat/white runs.
fn is_diagram_like(gray: &GrayImage) -> bool {
    let (w, h) = gray.dimensions();
    let raw = gray.as_raw();
    if raw.is_empty() {
        return true;
    }

    let mut seen = [false; 256];
    let mut flat_runs = 0u64;
    let mut extreme_bw = 0u64;
    let total = raw.len() as u64;
    let w_usize = w as usize;

    for y in 0..h as usize {
        let row = &raw[y * w_usize..(y + 1) * w_usize];
        for (x, &v) in row.iter().enumerate() {
            seen[usize::from(v)] = true;
            if v >= 248 || v <= 8 {
                extreme_bw += 1;
            }
            if x > 0 && row[x - 1] == v {
                flat_runs += 1;
            }
        }
    }

    let unique_levels = seen.iter().filter(|&&b| b).count();
    let flat_ratio = flat_runs as f64 / total as f64;
    let bw_ratio = extreme_bw as f64 / total as f64;

    unique_levels <= 32 || flat_ratio >= 0.72 || bw_ratio >= 0.55
}

fn encode_pixmap_gray4_png(
    pixmap: &tiny_skia::Pixmap,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let w = pixmap.width();
    let h = pixmap.height();
    let stride = (w as usize).div_ceil(2);
    let mut packed = vec![0u8; stride * (h as usize)];
    let rgba = pixmap.data();

    for y in 0..h as usize {
        let row_out = &mut packed[y * stride..(y + 1) * stride];
        let row_in = &rgba[y * (w as usize) * 4..(y + 1) * (w as usize) * 4];
        for x in 0..w as usize {
            let base = x * 4;
            let y8 = rgb_to_luma(row_in[base], row_in[base + 1], row_in[base + 2]);
            let nib = luma8_to_nibble(y8);
            if x % 2 == 0 {
                row_out[x / 2] = nib << 4;
            } else {
                row_out[x / 2] |= nib;
            }
        }
    }

    write_gray4_png(&packed, w, h, compression)
}

fn encode_luma8_gray4_png(
    gray: &GrayImage,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let (w, h) = gray.dimensions();
    let stride = (w as usize).div_ceil(2);
    let mut packed = vec![0u8; stride * (h as usize)];
    let raw = gray.as_raw();

    for y in 0..h as usize {
        let row_out = &mut packed[y * stride..(y + 1) * stride];
        let row_in = &raw[y * (w as usize)..(y + 1) * (w as usize)];
        for (x, &y8) in row_in.iter().enumerate() {
            let nib = luma8_to_nibble(y8);
            if x % 2 == 0 {
                row_out[x / 2] = nib << 4;
            } else {
                row_out[x / 2] |= nib;
            }
        }
    }

    write_gray4_png(&packed, w, h, compression)
}

fn write_gray4_png(
    packed: &[u8],
    width: u32,
    height: u32,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let mut out = Vec::with_capacity(packed.len() / 2 + 128);
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Four);
        encoder.set_compression(compression);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RasterError::Encode(e.to_string()))?;
        writer
            .write_image_data(packed)
            .map_err(|e| RasterError::Encode(e.to_string()))?;
    }
    Ok(out)
}

fn encode_pixmap_rgb_png(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>, RasterError> {
    let w = pixmap.width();
    let h = pixmap.height();
    let rgba = pixmap.data();
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in rgba.chunks_exact(4) {
        rgb.push(px[0]);
        rgb.push(px[1]);
        rgb.push(px[2]);
    }
    let mut out = Vec::with_capacity(rgb.len() / 4 + 128);
    {
        let mut encoder = png::Encoder::new(&mut out, w, h);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Balanced);
        encoder.set_filter(png::Filter::Adaptive);
        let mut writer = encoder
            .write_header()
            .map_err(|e| RasterError::Encode(e.to_string()))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| RasterError::Encode(e.to_string()))?;
    }
    Ok(out)
}

fn encode_luma8_jpeg(gray: &GrayImage, quality: u8) -> Result<Vec<u8>, RasterError> {
    let mut out = Vec::with_capacity(gray.as_raw().len() / 6 + 512);
    let mut enc = JpegEncoder::new_with_quality(&mut out, quality);
    enc.encode_image(gray)
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    Ok(out)
}

fn encode_color_rgb(rgb: &RgbImage) -> Result<EncodedImage, RasterError> {
    let mut out = Vec::with_capacity(rgb.as_raw().len() / 6 + 512);
    let mut enc = JpegEncoder::new_with_quality(&mut out, 85);
    enc.encode_image(rgb)
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    Ok(EncodedImage {
        bytes: out,
        ext: "jpg",
        media_type: "image/jpeg",
    })
}
