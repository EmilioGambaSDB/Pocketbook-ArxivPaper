//! Unified SSRF-proof `resvg`/`tiny-skia` 4-bit grayscale PNG rasterizer, smart figure encoder,
//! streaming row-by-row PNG downsampler, and embedded OFL font database.

pub mod cover;
mod figure;
pub(crate) mod png4;
mod stream_png;
mod svg;

use thiserror::Error;

use crate::model::Limits;

pub use cover::make_cover_png;
pub use figure::encode_figure;
pub use svg::{inline_svg_to_gray4_png, svg_to_gray4_png};
pub(crate) use svg::{
    render_svg_to_pixmap_with_opts, safe_usvg_options, svg_to_gray4_png_with_opts,
};

pub(crate) const MAX_IMAGE_DIM: u32 = 16_384;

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

pub(crate) fn bounded_eq_pixels(width_em: f32, height_em: f32) -> (u32, u32) {
    let mut w = f64::from(width_em) * f64::from(Limits::EQ_PX_PER_EM);
    let mut h = f64::from(height_em) * f64::from(Limits::EQ_PX_PER_EM);
    let max_edge = w.max(h);
    if max_edge > 2048.0 {
        let s = 2048.0 / max_edge;
        w *= s;
        h *= s;
    }
    let area = w * h;
    if area > 4_000_000.0 {
        let s = (4_000_000.0 / area).sqrt();
        w *= s;
        h *= s;
    }
    (w.ceil().max(1.0) as u32, h.ceil().max(1.0) as u32)
}

pub(crate) fn check_dimensions(width: u32, height: u32) -> Result<(), RasterError> {
    if width == 0 || height == 0 {
        return Err(RasterError::InvalidDimensions { width, height });
    }
    let pixels = u64::from(width).saturating_mul(u64::from(height));
    if pixels > Limits::MAX_DECODE_PIXELS {
        return Err(RasterError::ImageTooLarge {
            pixels,
            limit: Limits::MAX_DECODE_PIXELS,
        });
    }
    if width > MAX_IMAGE_DIM || height > MAX_IMAGE_DIM {
        return Err(RasterError::InvalidDimensions { width, height });
    }
    Ok(())
}
