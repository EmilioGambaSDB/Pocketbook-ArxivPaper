//! Row-streaming box-area downsampler, 4-bit grayscale PNG nibble packer, and JPEG encoders.

use image::codecs::jpeg::JpegEncoder;
use image::{GrayImage, RgbImage};
use resvg::tiny_skia;

use super::{EncodedImage, RasterError};

/// Streaming row-by-row area-box downsampler producing a `GrayImage` without full-size intermediates.
pub(crate) struct BoxDownsampler {
    src_h: u32,
    dst_w: usize,
    dst_h: u32,
    x_map: Vec<u16>,
    acc_sum: Vec<u64>,
    acc_cnt: Vec<u32>,
    cur_dy: usize,
    out: GrayImage,
}

impl BoxDownsampler {
    pub(crate) fn new(src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Self {
        let dst_w_us = dst_w as usize;
        let x_map = (0..u64::from(src_w))
            .map(|sx| ((sx * u64::from(dst_w)) / u64::from(src_w)) as u16)
            .collect();
        Self {
            src_h,
            dst_w: dst_w_us,
            dst_h,
            x_map,
            acc_sum: vec![0; dst_w_us],
            acc_cnt: vec![0; dst_w_us],
            cur_dy: 0,
            out: GrayImage::new(dst_w, dst_h),
        }
    }

    pub(crate) fn push_row(&mut self, sy: usize, luma_row: &[u8]) {
        let dy = ((sy as u64 * u64::from(self.dst_h)) / u64::from(self.src_h)) as usize;
        if dy != self.cur_dy {
            self.flush_row();
            self.cur_dy = dy;
        }
        for (&dx, &y8) in self.x_map.iter().zip(luma_row.iter()) {
            let idx = usize::from(dx);
            self.acc_sum[idx] += u64::from(y8);
            self.acc_cnt[idx] += 1;
        }
    }

    pub(crate) fn finish(mut self) -> GrayImage {
        self.flush_row();
        self.out
    }

    fn flush_row(&mut self) {
        let start = self.cur_dy * self.dst_w;
        let dst_row = &mut self.out.as_mut()[start..start + self.dst_w];
        for ((sum, cnt), dst) in self
            .acc_sum
            .iter_mut()
            .zip(self.acc_cnt.iter_mut())
            .zip(dst_row.iter_mut())
        {
            if *cnt > 0 {
                let c = u64::from(*cnt);
                *dst = ((*sum + c / 2) / c) as u8;
                *sum = 0;
                *cnt = 0;
            }
        }
    }
}

#[inline]
pub(crate) fn scaled_dims(src_w: u32, src_h: u32, max_width: u32) -> (u32, u32) {
    let cap = max_width.max(1);
    if src_w <= cap {
        return (src_w, src_h);
    }
    let new_h = ((u64::from(src_h) * u64::from(cap)) / u64::from(src_w)).max(1) as u32;
    (cap, new_h)
}

#[inline]
pub(crate) const fn rgb_to_luma(r: u8, g: u8, b: u8) -> u8 {
    // Rec.709 integer luminance approximation (0.2126 R + 0.7152 G + 0.0722 B).
    ((54u32 * (r as u32) + 183u32 * (g as u32) + 19u32 * (b as u32) + 128) >> 8) as u8
}

#[inline]
pub(crate) const fn blend_luma_white(y: u8, alpha: u8) -> u8 {
    if alpha == 255 {
        y
    } else if alpha == 0 {
        255
    } else {
        let a = alpha as u16;
        (((y as u16) * a + 255 * (255 - a) + 127) / 255) as u8
    }
}

#[inline]
const fn luma8_to_nibble(y: u8) -> u8 {
    (((y as u16) * 15 + 127) / 255) as u8
}

pub(crate) fn encode_pixmap_gray4_png(
    pixmap: &tiny_skia::Pixmap,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    pack_gray4_png::<4>(
        pixmap.data(),
        pixmap.width(),
        pixmap.height(),
        compression,
        |px| rgb_to_luma(px[0], px[1], px[2]),
    )
}

pub(crate) fn encode_luma8_gray4_png(
    gray: &GrayImage,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let (w, h) = gray.dimensions();
    pack_gray4_png::<1>(gray.as_raw(), w, h, compression, |px| px[0])
}

fn pack_gray4_png<const STEP: usize>(
    src: &[u8],
    width: u32,
    height: u32,
    compression: png::Compression,
    luma: impl Fn(&[u8]) -> u8,
) -> Result<Vec<u8>, RasterError> {
    let w_us = width as usize;
    let stride = w_us.div_ceil(2);
    let pairs = w_us / 2;
    let has_tail = (w_us & 1) != 0;
    let mut packed = vec![0u8; stride * height as usize];

    for y in 0..height as usize {
        let row_out = &mut packed[y * stride..(y + 1) * stride];
        let row_in = &src[y * w_us * STEP..(y + 1) * w_us * STEP];
        for (dst, pair) in row_out[..pairs]
            .iter_mut()
            .zip(row_in.chunks_exact(STEP * 2))
        {
            *dst =
                (luma8_to_nibble(luma(&pair[..STEP])) << 4) | luma8_to_nibble(luma(&pair[STEP..]));
        }
        if has_tail {
            row_out[pairs] = luma8_to_nibble(luma(&row_in[pairs * STEP * 2..])) << 4;
        }
    }

    write_png(
        &packed,
        width,
        height,
        png::ColorType::Grayscale,
        png::BitDepth::Four,
        compression,
    )
}

pub(crate) fn encode_pixmap_rgb_png(pixmap: &tiny_skia::Pixmap) -> Result<Vec<u8>, RasterError> {
    let (w, h) = (pixmap.width(), pixmap.height());
    let mut rgb = Vec::with_capacity((w as usize) * (h as usize) * 3);
    for px in pixmap.data().as_chunks::<4>().0 {
        rgb.extend_from_slice(&px[..3]);
    }
    write_png(
        &rgb,
        w,
        h,
        png::ColorType::Rgb,
        png::BitDepth::Eight,
        png::Compression::Fast,
    )
}

fn write_png(
    data: &[u8],
    width: u32,
    height: u32,
    color: png::ColorType,
    depth: png::BitDepth,
    compression: png::Compression,
) -> Result<Vec<u8>, RasterError> {
    let mut out = Vec::with_capacity(data.len() / 2 + 128);
    let mut encoder = png::Encoder::new(&mut out, width, height);
    encoder.set_color(color);
    encoder.set_depth(depth);
    encoder.set_compression(compression);
    // Single-pass Sub filter is ~5x faster than Adaptive while compressing flat e-ink runs tightly.
    encoder.set_filter(png::Filter::Sub);
    let mut writer = encoder
        .write_header()
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    writer
        .write_image_data(data)
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    drop(writer);
    Ok(out)
}

pub(crate) fn encode_luma8_jpeg(gray: &GrayImage, quality: u8) -> Result<Vec<u8>, RasterError> {
    let mut out = Vec::with_capacity(gray.as_raw().len() / 6 + 512);
    JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(gray)
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    Ok(out)
}

pub(crate) fn encode_color_rgb(rgb: &RgbImage) -> Result<EncodedImage, RasterError> {
    let mut out = Vec::with_capacity(rgb.as_raw().len() / 6 + 512);
    JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(rgb)
        .map_err(|e| RasterError::Encode(e.to_string()))?;
    Ok(EncodedImage {
        bytes: out,
        ext: "jpg",
        media_type: "image/jpeg",
    })
}
