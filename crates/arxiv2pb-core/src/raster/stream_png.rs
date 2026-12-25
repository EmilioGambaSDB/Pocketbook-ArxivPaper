//! Row-by-row streaming PNG decoder fusing alpha white-flattening, Rec.709 luma, and box downsampling.

use std::io::Cursor;

use image::GrayImage;

use super::png4::{BoxDownsampler, blend_luma_white, rgb_to_luma, scaled_dims};
use super::{RasterError, check_dimensions};

/// Streams a non-interlaced PNG row-by-row directly into a target-sized `GrayImage` without
/// allocating a full-resolution RGBA buffer (eliminates ~150 MiB RSS spikes on 6000px plots).
/// Returns `Ok(None)` for interlaced or non-8-bit output so the caller falls back to `image`.
pub(crate) fn try_stream_png_to_gray(
    raw_bytes: &[u8],
    max_width: u32,
) -> Result<Option<GrayImage>, RasterError> {
    let limits = png::Limits {
        bytes: 32 * 1024 * 1024,
    };
    let mut decoder = png::Decoder::new_with_limits(Cursor::new(raw_bytes), limits);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| RasterError::Decode(e.to_string()))?;

    let (src_w, src_h, interlaced) = (
        reader.info().width,
        reader.info().height,
        reader.info().interlaced,
    );
    check_dimensions(src_w, src_h)?;
    let (color_type, bit_depth) = reader.output_color_type();
    if interlaced || bit_depth != png::BitDepth::Eight {
        return Ok(None);
    }

    let (dst_w, dst_h) = scaled_dims(src_w, src_h, max_width);
    let src_w_us = src_w as usize;
    if dst_w == src_w && dst_h == src_h {
        let mut out = GrayImage::new(dst_w, dst_h);
        for sy in 0..src_h as usize {
            let row = next_png_row(&mut reader)?;
            let dst = &mut out.as_mut()[sy * src_w_us..(sy + 1) * src_w_us];
            convert_row_to_luma(row, color_type, dst);
        }
        return Ok(Some(out));
    }

    let mut downsampler = BoxDownsampler::new(src_w, src_h, dst_w, dst_h);
    let mut luma_row = vec![0u8; src_w_us];
    for sy in 0..src_h as usize {
        let row = next_png_row(&mut reader)?;
        convert_row_to_luma(row, color_type, &mut luma_row);
        downsampler.push_row(sy, &luma_row);
    }
    Ok(Some(downsampler.finish()))
}

fn next_png_row<'a>(reader: &'a mut png::Reader<Cursor<&[u8]>>) -> Result<&'a [u8], RasterError> {
    reader
        .next_row()
        .map_err(|e| RasterError::Decode(e.to_string()))?
        .map(|row| row.data())
        .ok_or_else(|| RasterError::Decode("truncated PNG image data".to_owned()))
}

pub(crate) fn convert_row_to_luma(src: &[u8], color_type: png::ColorType, dst: &mut [u8]) {
    match color_type {
        png::ColorType::Grayscale => {
            let n = src.len().min(dst.len());
            dst[..n].copy_from_slice(&src[..n]);
        }
        png::ColorType::GrayscaleAlpha => {
            for (d, px) in dst.iter_mut().zip(src.as_chunks::<2>().0) {
                *d = blend_luma_white(px[0], px[1]);
            }
        }
        png::ColorType::Rgb => {
            for (d, px) in dst.iter_mut().zip(src.as_chunks::<3>().0) {
                *d = rgb_to_luma(px[0], px[1], px[2]);
            }
        }
        png::ColorType::Rgba => {
            for (d, px) in dst.iter_mut().zip(src.as_chunks::<4>().0) {
                *d = blend_luma_white(rgb_to_luma(px[0], px[1], px[2]), px[3]);
            }
        }
        png::ColorType::Indexed => dst.fill(255),
    }
}
