//! Unified SSRF-proof `resvg`/`tiny-skia` 4-bit grayscale PNG rasterizer, smart figure encoder,
//! streaming row-by-row PNG downsampler, and embedded OFL font database.

pub mod cover;
mod figure;
mod png4;
mod stream_png;
mod svg;

use thiserror::Error;

use crate::model::Limits;

pub use cover::make_cover_png;
pub use figure::encode_figure;
pub use svg::{inline_svg_to_gray4_png, shared_fontdb, svg_to_gray4_png};
pub(crate) use svg::{safe_usvg_options, svg_to_gray4_png_with_opts};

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
    Ok(())
}
