//! Smart e-ink figure decoder/encoder (4-bit PNG for diagrams, grayscale JPEG for photos).

use std::io::Cursor;

use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, ImageReader, Rgb, RgbImage};

use crate::model::FigureColor;

use super::png4::{
    BoxDownsampler, blend_luma_white, encode_color_rgb, encode_luma8_gray4_png, encode_luma8_jpeg,
    encode_pixmap_gray4_png, encode_pixmap_rgb_png, scaled_dims,
};
use super::stream_png::{convert_row_to_luma, try_stream_png_to_gray};
use super::svg::{looks_like_svg, render_svg_to_pixmap};
use super::{EncodedImage, RasterError, check_dimensions};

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
        let bytes = match color {
            FigureColor::Grayscale => encode_pixmap_gray4_png(&pixmap, png::Compression::Balanced)?,
            FigureColor::Color => encode_pixmap_rgb_png(&pixmap)?,
        };
        return Ok(EncodedImage {
            bytes,
            ext: "png",
            media_type: "image/png",
        });
    }

    if color == FigureColor::Grayscale
        && raw_bytes.starts_with(b"\x89PNG\r\n\x1a\n")
        && let Some(gray) = try_stream_png_to_gray(raw_bytes, max_width)?
    {
        return encode_gray_smart(&gray);
    }

    let decoded = decode_bounded_raster(raw_bytes)?;
    match color {
        FigureColor::Grayscale => {
            encode_gray_smart(&dynamic_to_gray_downsampled(decoded, max_width))
        }
        FigureColor::Color => {
            let rgb = flatten_onto_white(decoded);
            let (dst_w, dst_h) = scaled_dims(rgb.width(), rgb.height(), max_width);
            let resized = if dst_w < rgb.width() {
                image::imageops::resize(&rgb, dst_w, dst_h, FilterType::Triangle)
            } else {
                rgb
            };
            encode_color_rgb(&resized)
        }
    }
}

fn open_image_reader(raw_bytes: &[u8]) -> Result<ImageReader<Cursor<&[u8]>>, RasterError> {
    ImageReader::new(Cursor::new(raw_bytes))
        .with_guessed_format()
        .map_err(|e| RasterError::Decode(e.to_string()))
}

fn decode_bounded_raster(raw_bytes: &[u8]) -> Result<DynamicImage, RasterError> {
    let (w, h) = open_image_reader(raw_bytes)?
        .into_dimensions()
        .map_err(|e| RasterError::Decode(e.to_string()))?;
    check_dimensions(w, h)?;

    let mut reader = open_image_reader(raw_bytes)?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(16_384);
    limits.max_image_height = Some(16_384);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    reader
        .decode()
        .map_err(|e| RasterError::Decode(e.to_string()))
}

fn dynamic_to_gray_downsampled(img: DynamicImage, max_width: u32) -> GrayImage {
    let gray = match img {
        DynamicImage::ImageLuma8(g) => g,
        DynamicImage::ImageLumaA8(ga) => {
            let mut out = GrayImage::new(ga.width(), ga.height());
            convert_row_to_luma(
                ga.as_raw(),
                png::ColorType::GrayscaleAlpha,
                ga.as_raw().len(),
                out.as_mut(),
            );
            out
        }
        DynamicImage::ImageRgb8(rgb) => {
            let mut out = GrayImage::new(rgb.width(), rgb.height());
            convert_row_to_luma(
                rgb.as_raw(),
                png::ColorType::Rgb,
                rgb.as_raw().len(),
                out.as_mut(),
            );
            out
        }
        other => {
            let rgba = other.into_rgba8();
            let mut out = GrayImage::new(rgba.width(), rgba.height());
            convert_row_to_luma(
                rgba.as_raw(),
                png::ColorType::Rgba,
                rgba.as_raw().len(),
                out.as_mut(),
            );
            out
        }
    };

    let (src_w, src_h) = gray.dimensions();
    let (dst_w, dst_h) = scaled_dims(src_w, src_h, max_width);
    if dst_w == src_w && dst_h == src_h {
        return gray;
    }
    let mut downsampler = BoxDownsampler::new(src_w, src_h, dst_w, dst_h);
    let src_w_us = src_w as usize;
    for sy in 0..src_h as usize {
        downsampler.push_row(sy, &gray.as_raw()[sy * src_w_us..(sy + 1) * src_w_us]);
    }
    downsampler.finish()
}

fn flatten_onto_white(img: DynamicImage) -> RgbImage {
    match img {
        DynamicImage::ImageRgb8(rgb) => rgb,
        DynamicImage::ImageLuma8(gray) => {
            let mut out = RgbImage::new(gray.width(), gray.height());
            for (dst, src) in out.pixels_mut().zip(gray.pixels()) {
                *dst = Rgb([src.0[0]; 3]);
            }
            out
        }
        other => {
            let rgba = other.into_rgba8();
            let mut out = RgbImage::new(rgba.width(), rgba.height());
            for (dst, src) in out.pixels_mut().zip(rgba.pixels()) {
                let [r, g, b, a] = src.0;
                *dst = Rgb([
                    blend_luma_white(r, a),
                    blend_luma_white(g, a),
                    blend_luma_white(b, a),
                ]);
            }
            out
        }
    }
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

fn is_diagram_like(gray: &GrayImage) -> bool {
    let (w, h) = gray.dimensions();
    let raw = gray.as_raw();
    if raw.is_empty() {
        return true;
    }
    let (mut seen, mut flat_runs, mut extreme_bw) = ([false; 256], 0u64, 0u64);
    let w_us = w as usize;
    for y in 0..h as usize {
        let row = &raw[y * w_us..(y + 1) * w_us];
        for (x, &v) in row.iter().enumerate() {
            seen[usize::from(v)] = true;
            extreme_bw += u64::from(v >= 248 || v <= 8);
            flat_runs += u64::from(x > 0 && row[x - 1] == v);
        }
    }
    let total = raw.len() as f64;
    let unique = seen.iter().filter(|&&b| b).count();
    unique <= 32 || (flat_runs as f64 / total) >= 0.72 || (extreme_bw as f64 / total) >= 0.55
}
