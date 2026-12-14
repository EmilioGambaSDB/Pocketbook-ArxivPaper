//! Unified SSRF-proof `resvg`/`tiny-skia` 4-bit grayscale PNG rasterizer, smart figure encoder,
//! streaming row-by-row PNG downsampler, and embedded OFL font database.

pub mod cover;

use std::io::Cursor;
use std::sync::{Arc, OnceLock};

use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageReader, Rgb, RgbImage};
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

pub(crate) fn svg_to_gray4_png_with_compression(
    svg: &str,
    width_px: u32,
    height_px: u32,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let opts = safe_usvg_options();
    svg_to_gray4_png_with_opts(svg, width_px, height_px, compression, &opts)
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

    // Fast streaming path for non-interlaced PNGs in grayscale mode: decodes one scanline at a
    // time and fuses white-flattening + Rec.709 luma + box-area downsampling directly into the
    // target-sized GrayImage (eliminates ~150 MiB peak RSS spikes on 6000px scientific plots).
    if color == FigureColor::Grayscale
        && raw_bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && let Some(gray) = try_stream_png_to_gray(raw_bytes, max_width)?
    {
        return encode_gray_smart(&gray);
    }

    // 1. Inspect dimensions from header BEFORE allocating pixel buffers (blocks decompression bombs).
    let dim_reader = ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    let (w, h) = dim_reader
        .into_dimensions()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    check_dimensions(w, h)?;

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

    match color {
        FigureColor::Grayscale => {
            let gray = dynamic_to_gray_downsampled(decoded, max_width);
            encode_gray_smart(&gray)
        }
        FigureColor::Color => {
            let rgb = flatten_onto_white(decoded);
            let resized = if rgb.width() > max_width {
                let new_h = ((u64::from(rgb.height()) * u64::from(max_width))
                    / u64::from(rgb.width()))
                .max(1) as u32;
                image::imageops::resize(&rgb, max_width, new_h, FilterType::Triangle)
            } else {
                rgb
            };
            encode_color_rgb(&resized)
        }
    }
}

fn check_dimensions(w: u32, h: u32) -> Result<(), RasterError> {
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
    Ok(())
}

/// Streams a non-interlaced PNG row-by-row into a white-flattened, box-downsampled `GrayImage`.
/// Returns `Ok(None)` if the PNG is interlaced (caller falls back to `image::ImageReader`).
fn try_stream_png_to_gray(
    raw_bytes: &[u8],
    max_width: u32,
) -> Result<Option<GrayImage>, RasterError> {
    let mut decoder = png::Decoder::new(Cursor::new(raw_bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| RasterError::Decode(e.to_string()))?;

    let info = reader.info();
    let src_w = info.width;
    let src_h = info.height;
    let interlaced = info.interlaced;
    check_dimensions(src_w, src_h)?;

    if interlaced {
        return Ok(None);
    }

    let (color_type, bit_depth) = reader.output_color_type();
    if bit_depth != png::BitDepth::Eight {
        return Ok(None);
    }

    let (dst_w, dst_h) = if src_w > max_width {
        let new_h = ((u64::from(src_h) * u64::from(max_width)) / u64::from(src_w)).max(1) as u32;
        (max_width, new_h)
    } else {
        (src_w, src_h)
    };

    let mut out = GrayImage::new(dst_w, dst_h);
    let out_raw = out.as_mut();
    let src_w_usize = src_w as usize;
    let dst_w_usize = dst_w as usize;

    if dst_w == src_w && dst_h == src_h {
        let mut sy = 0usize;
        while sy < src_h as usize {
            let row = reader
                .next_row()
                .map_err(|e| RasterError::Decode(e.to_string()))?
                .ok_or_else(|| RasterError::Decode("truncated PNG image data".to_owned()))?;
            let dst_row = &mut out_raw[sy * dst_w_usize..(sy + 1) * dst_w_usize];
            convert_png_row_to_luma(row.data(), color_type, src_w_usize, dst_row);
            sy += 1;
        }
        return Ok(Some(out));
    }

    // Precompute source-x -> destination-x mapping once (zero division inside the hot pixel loop).
    let x_map: Vec<usize> = (0..src_w_usize)
        .map(|sx| ((sx as u64 * u64::from(dst_w)) / u64::from(src_w)) as usize)
        .collect();
    let mut acc_sum = vec![0u32; dst_w_usize];
    let mut acc_cnt = vec![0u32; dst_w_usize];
    let mut luma_row = vec![0u8; src_w_usize];
    let mut cur_dy = 0usize;

    for sy in 0..src_h as usize {
        let row = reader
            .next_row()
            .map_err(|e| RasterError::Decode(e.to_string()))?
            .ok_or_else(|| RasterError::Decode("truncated PNG image data".to_owned()))?;
        let dy = ((sy as u64 * u64::from(dst_h)) / u64::from(src_h)) as usize;
        if dy != cur_dy {
            flush_box_row(
                &mut acc_sum,
                &mut acc_cnt,
                &mut out_raw[cur_dy * dst_w_usize..(cur_dy + 1) * dst_w_usize],
            );
            cur_dy = dy;
        }
        convert_png_row_to_luma(row.data(), color_type, src_w_usize, &mut luma_row);
        for (&dx, &y8) in x_map.iter().zip(luma_row.iter()) {
            acc_sum[dx] += u32::from(y8);
            acc_cnt[dx] += 1;
        }
    }
    flush_box_row(
        &mut acc_sum,
        &mut acc_cnt,
        &mut out_raw[cur_dy * dst_w_usize..(cur_dy + 1) * dst_w_usize],
    );

    Ok(Some(out))
}

#[inline]
fn flush_box_row(acc_sum: &mut [u32], acc_cnt: &mut [u32], dst_row: &mut [u8]) {
    for ((sum, cnt), dst) in acc_sum
        .iter_mut()
        .zip(acc_cnt.iter_mut())
        .zip(dst_row.iter_mut())
    {
        if let Some(avg) = (*sum + (*cnt / 2)).checked_div(*cnt) {
            *dst = avg as u8;
            *sum = 0;
            *cnt = 0;
        }
    }
}

fn convert_png_row_to_luma(src: &[u8], color_type: png::ColorType, width: usize, dst: &mut [u8]) {
    match color_type {
        png::ColorType::Grayscale => {
            let n = width.min(src.len()).min(dst.len());
            dst[..n].copy_from_slice(&src[..n]);
        }
        png::ColorType::GrayscaleAlpha => {
            for (d, px) in dst.iter_mut().zip(src.chunks_exact(2)) {
                *d = blend_luma_white(px[0], px[1]);
            }
        }
        png::ColorType::Rgb => {
            for (d, px) in dst.iter_mut().zip(src.chunks_exact(3)) {
                *d = rgb_to_luma(px[0], px[1], px[2]);
            }
        }
        png::ColorType::Rgba => {
            for (d, px) in dst.iter_mut().zip(src.chunks_exact(4)) {
                let y = rgb_to_luma(px[0], px[1], px[2]);
                *d = blend_luma_white(y, px[3]);
            }
        }
        png::ColorType::Indexed => {
            // EXPAND converts Indexed to Rgb/Rgba; keep safe fallback.
            dst.fill(255);
        }
    }
}

#[inline]
const fn blend_luma_white(y: u8, alpha: u8) -> u8 {
    if alpha == 255 {
        y
    } else if alpha == 0 {
        255
    } else {
        let a = alpha as u16;
        let inv = 255u16 - a;
        (((y as u16) * a + 255 * inv + 127) / 255) as u8
    }
}

/// Converts a decoded `DynamicImage` directly into a white-flattened, optionally box-downsampled
/// `GrayImage` without intermediate RGBA clones or 3-channel resizing.
fn dynamic_to_gray_downsampled(img: DynamicImage, max_width: u32) -> GrayImage {
    let gray = match img {
        DynamicImage::ImageLuma8(g) => g,
        DynamicImage::ImageLumaA8(ga) => {
            let (w, h) = ga.dimensions();
            let mut out = GrayImage::new(w, h);
            for (dst, src) in out.as_mut().iter_mut().zip(ga.as_raw().chunks_exact(2)) {
                *dst = blend_luma_white(src[0], src[1]);
            }
            out
        }
        DynamicImage::ImageRgb8(rgb) => {
            let (w, h) = rgb.dimensions();
            let mut out = GrayImage::new(w, h);
            for (dst, src) in out.as_mut().iter_mut().zip(rgb.as_raw().chunks_exact(3)) {
                *dst = rgb_to_luma(src[0], src[1], src[2]);
            }
            out
        }
        DynamicImage::ImageRgba8(rgba) => {
            let (w, h) = rgba.dimensions();
            let mut out = GrayImage::new(w, h);
            for (dst, src) in out.as_mut().iter_mut().zip(rgba.as_raw().chunks_exact(4)) {
                *dst = blend_luma_white(rgb_to_luma(src[0], src[1], src[2]), src[3]);
            }
            out
        }
        other => {
            let rgba = other.into_rgba8();
            let (w, h) = rgba.dimensions();
            let mut out = GrayImage::new(w, h);
            for (dst, src) in out.as_mut().iter_mut().zip(rgba.as_raw().chunks_exact(4)) {
                *dst = blend_luma_white(rgb_to_luma(src[0], src[1], src[2]), src[3]);
            }
            out
        }
    };

    let (src_w, src_h) = gray.dimensions();
    if src_w <= max_width {
        return gray;
    }
    let dst_w = max_width;
    let dst_h = ((u64::from(src_h) * u64::from(dst_w)) / u64::from(src_w)).max(1) as u32;
    box_downsample_gray(&gray, dst_w, dst_h)
}

fn box_downsample_gray(src: &GrayImage, dst_w: u32, dst_h: u32) -> GrayImage {
    let (src_w, src_h) = src.dimensions();
    let src_w_usize = src_w as usize;
    let dst_w_usize = dst_w as usize;
    let mut out = GrayImage::new(dst_w, dst_h);
    let out_raw = out.as_mut();
    let src_raw = src.as_raw();

    let x_map: Vec<usize> = (0..src_w_usize)
        .map(|sx| ((sx as u64 * u64::from(dst_w)) / u64::from(src_w)) as usize)
        .collect();
    let mut acc_sum = vec![0u32; dst_w_usize];
    let mut acc_cnt = vec![0u32; dst_w_usize];
    let mut cur_dy = 0usize;

    for sy in 0..src_h as usize {
        let dy = ((sy as u64 * u64::from(dst_h)) / u64::from(src_h)) as usize;
        if dy != cur_dy {
            flush_box_row(
                &mut acc_sum,
                &mut acc_cnt,
                &mut out_raw[cur_dy * dst_w_usize..(cur_dy + 1) * dst_w_usize],
            );
            cur_dy = dy;
        }
        let row = &src_raw[sy * src_w_usize..(sy + 1) * src_w_usize];
        for (&dx, &y8) in x_map.iter().zip(row.iter()) {
            acc_sum[dx] += u32::from(y8);
            acc_cnt[dx] += 1;
        }
    }
    flush_box_row(
        &mut acc_sum,
        &mut acc_cnt,
        &mut out_raw[cur_dy * dst_w_usize..(cur_dy + 1) * dst_w_usize],
    );
    out
}

fn encode_gray_smart(gray: &GrayImage) -> Result<EncodedImage, RasterError> {
    if is_diagram_like(gray) {
        Ok(EncodedImage {
            bytes: encode_luma8_gray4_png(gray, png::Compression::Balanced)?,
            ext: "png",
            media_type: "image/png",
        })
    } else {
        Ok(EncodedImage {
            bytes: encode_luma8_jpeg(gray, 82)?,
            ext: "jpg",
            media_type: "image/jpeg",
        })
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

    check_dimensions(target_w, target_h)?;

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

fn flatten_onto_white(img: DynamicImage) -> RgbImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => rgb,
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
            let rgba = other.into_rgba8();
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
    let w_usize = w as usize;
    let stride = w_usize.div_ceil(2);
    let mut packed = vec![0u8; stride * (h as usize)];
    let rgba = pixmap.data();
    let pairs = w_usize / 2;
    let has_tail = (w_usize & 1) != 0;

    for y in 0..h as usize {
        let row_out = &mut packed[y * stride..(y + 1) * stride];
        let row_in = &rgba[y * w_usize * 4..(y + 1) * w_usize * 4];
        for (dst, px2) in row_out[..pairs].iter_mut().zip(row_in.chunks_exact(8)) {
            let n0 = luma8_to_nibble(rgb_to_luma(px2[0], px2[1], px2[2]));
            let n1 = luma8_to_nibble(rgb_to_luma(px2[4], px2[5], px2[6]));
            *dst = (n0 << 4) | n1;
        }
        if has_tail {
            let base = pairs * 8;
            let n0 = luma8_to_nibble(rgb_to_luma(
                row_in[base],
                row_in[base + 1],
                row_in[base + 2],
            ));
            row_out[pairs] = n0 << 4;
        }
    }

    write_gray4_png(&packed, w, h, compression)
}

fn encode_luma8_gray4_png(
    gray: &GrayImage,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let (w, h) = gray.dimensions();
    let w_usize = w as usize;
    let stride = w_usize.div_ceil(2);
    let mut packed = vec![0u8; stride * (h as usize)];
    let raw = gray.as_raw();
    let pairs = w_usize / 2;
    let has_tail = (w_usize & 1) != 0;

    for y in 0..h as usize {
        let row_out = &mut packed[y * stride..(y + 1) * stride];
        let row_in = &raw[y * w_usize..(y + 1) * w_usize];
        for (dst, px2) in row_out[..pairs].iter_mut().zip(row_in.chunks_exact(2)) {
            let n0 = luma8_to_nibble(px2[0]);
            let n1 = luma8_to_nibble(px2[1]);
            *dst = (n0 << 4) | n1;
        }
        if has_tail {
            row_out[pairs] = luma8_to_nibble(row_in[pairs * 2]) << 4;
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
        // Single-pass Sub filter is ~5x faster than Adaptive while compressing flat e-ink runs tightly.
        encoder.set_filter(png::Filter::Sub);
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
        encoder.set_compression(png::Compression::Fast);
        encoder.set_filter(png::Filter::Sub);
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
