#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::io::Cursor;

use arxiv2pb_core::math::{MathJob, render_equation_svg};
use arxiv2pb_core::raster::{
    RasterError, encode_figure, inline_svg_to_gray4_png, make_cover_png, svg_to_gray4_png,
};
use arxiv2pb_core::{ArxivId, DocumentId, FigureColor, Limits, PaperMeta};

fn decode_png_ihdr_and_pixels(bytes: &[u8]) -> (png::Info<'static>, Vec<u8>) {
    let decoder = png::Decoder::new(Cursor::new(bytes));
    let mut reader = decoder.read_info().expect("valid PNG bytes");
    let info = reader.info().clone();
    let mut buf = vec![0; reader.output_buffer_size().unwrap()];
    let out = reader.next_frame(&mut buf).expect("decodable PNG frame");
    buf.truncate(out.buffer_size());
    (info, buf)
}

fn count_dark_gray4_pixels(info: &png::Info<'_>, packed: &[u8]) -> usize {
    assert_eq!(info.color_type, png::ColorType::Grayscale);
    assert_eq!(info.bit_depth, png::BitDepth::Four);
    let stride = (info.width as usize).div_ceil(2);
    let mut dark = 0usize;
    for y in 0..info.height as usize {
        let row = &packed[y * stride..(y + 1) * stride];
        for x in 0..info.width as usize {
            let byte = row[x / 2];
            let nibble = if x % 2 == 0 { byte >> 4 } else { byte & 0x0f };
            if nibble < 12 {
                dark += 1;
            }
        }
    }
    dark
}

#[test]
fn mathra_equation_rasterizes_to_4bit_grayscale_png_with_ink() {
    let job = MathJob {
        mathml: r#"<math xmlns="http://www.w3.org/1998/Math/MathML" display="block"><mrow><mi>E</mi><mo>=</mo><mi>m</mi><msup><mi>c</mi><mn>2</mn></msup></mrow></math>"#.into(),
        alttext: r"E = m c^2".into(),
        display: true,
    };
    let rendered = render_equation_svg(&job, Some(28.0)).expect("mathra should render E=mc^2");
    let w = (rendered.width_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;
    let h = (rendered.height_em * Limits::EQ_PX_PER_EM).ceil().max(1.0) as u32;

    let png_bytes = svg_to_gray4_png(&rendered.svg, w, h).expect("equation PNG should render");
    let (info, pixels) = decode_png_ihdr_and_pixels(&png_bytes);
    assert_eq!(info.width, w);
    assert_eq!(info.height, h);
    assert_eq!(info.color_type, png::ColorType::Grayscale);
    assert_eq!(info.bit_depth, png::BitDepth::Four);
    let dark = count_dark_gray4_pixels(&info, &pixels);
    assert!(
        dark > 50,
        "expected visible equation ink, got {dark} dark pixels"
    );
}

#[test]
fn svg_text_renders_latin_extended_and_greek_with_embedded_fonts_review_focus_3() {
    let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" width="400" height="80" viewBox="0 0 400 80">
  <text x="10" y="55" font-size="36" fill="#000000">α + β = Łukasz</text>
</svg>"##;
    let png_bytes = inline_svg_to_gray4_png(svg, 1400).expect("inline SVG text should render");
    let (info, pixels) = decode_png_ihdr_and_pixels(&png_bytes);
    let dark = count_dark_gray4_pixels(&info, &pixels);
    assert!(
        dark > 500,
        "embedded OFL fonts must render Latin-Ext + Greek <text>, got only {dark} dark pixels"
    );
}

#[test]
fn svg_external_file_image_href_is_blocked_without_reading_disk_review_focus_3() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="120" height="120" viewBox="0 0 120 120">
  <image xlink:href="file:///etc/passwd" width="100" height="100"/>
  <image href="https://169.254.169.254/latest/meta-data/" width="100" height="100"/>
</svg>"#;
    let png_bytes = svg_to_gray4_png(svg, 120, 120).expect("SSRF SVG should fail-safe to blank");
    let (info, pixels) = decode_png_ihdr_and_pixels(&png_bytes);
    let dark = count_dark_gray4_pixels(&info, &pixels);
    assert_eq!(dark, 0, "external <image> href must render zero pixels");
}

#[test]
fn png_decompression_bomb_is_rejected_before_pixel_allocation_review_focus_4() {
    // Craft a minimal valid PNG signature + IHDR chunk claiming 20000x20000 (400 MP > 16 MP limit).
    let mut bomb = Vec::new();
    bomb.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]); // PNG signature
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(b"IHDR");
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&20_000u32.to_be_bytes());
    ihdr.extend_from_slice(&[8, 2, 0, 0, 0]); // 8-bit RGB
    let crc = crc32_ieee(&ihdr);
    bomb.extend_from_slice(&13u32.to_be_bytes());
    bomb.extend_from_slice(&ihdr);
    bomb.extend_from_slice(&crc.to_be_bytes());
    // Minimal IDAT chunk so PNG header parser sees a complete header before pixel decode.
    let idat = b"IDAT\x78\x9c\x03\x00\x00\x00\x00\x01";
    bomb.extend_from_slice(&8u32.to_be_bytes());
    bomb.extend_from_slice(idat);
    bomb.extend_from_slice(&crc32_ieee(idat).to_be_bytes());
    // Minimal IEND chunk
    bomb.extend_from_slice(&0u32.to_be_bytes());
    bomb.extend_from_slice(b"IEND");
    bomb.extend_from_slice(&crc32_ieee(b"IEND").to_be_bytes());

    let err = encode_figure(&bomb, false, FigureColor::Grayscale, 1400).unwrap_err();
    assert!(
        matches!(
            err,
            RasterError::ImageTooLarge {
                pixels: 400_000_000,
                ..
            }
        ),
        "expected ImageTooLarge for 20000x20000 bomb, got {err:?}"
    );
}

#[test]
fn smart_grayscale_picks_4bit_png_for_diagram_and_jpeg_for_noisy_photo() {
    // 1. Crisp 4-color diagram on white background (300x200).
    let mut diag = image::RgbImage::from_pixel(300, 200, image::Rgb([255, 255, 255]));
    for x in 20..280 {
        diag.put_pixel(x, 40, image::Rgb([0, 0, 0]));
        diag.put_pixel(x, 160, image::Rgb([0, 0, 0]));
    }
    for y in 40..160 {
        diag.put_pixel(20, y, image::Rgb([0, 0, 0]));
        diag.put_pixel(280, y, image::Rgb([0, 0, 0]));
        for x in 80..220 {
            if (80..120).contains(&y) {
                diag.put_pixel(x, y, image::Rgb([180, 180, 180]));
            }
        }
    }
    let mut diag_png = Vec::new();
    image::DynamicImage::ImageRgb8(diag)
        .write_to(&mut Cursor::new(&mut diag_png), image::ImageFormat::Png)
        .unwrap();
    let enc_diag = encode_figure(&diag_png, false, FigureColor::Grayscale, 1400).unwrap();
    assert_eq!(
        enc_diag.ext, "png",
        "crisp diagram should encode as 4-bit PNG"
    );
    let (info, _) = decode_png_ihdr_and_pixels(&enc_diag.bytes);
    assert_eq!(info.color_type, png::ColorType::Grayscale);
    assert_eq!(info.bit_depth, png::BitDepth::Four);

    // 2. Continuous-tone noisy photographic gradient (300x200).
    let mut photo = image::RgbImage::new(300, 200);
    let mut seed = 0x1234_5678u32;
    for y in 0..200u16 {
        for x in 0..300u16 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let noise = i32::from((seed >> 24) as u8) % 31 - 15;
            let base = i32::from(x) * 200 / 300 + i32::from(y) * 55 / 200;
            let v = (base + noise).clamp(15, 240) as u8;
            photo.put_pixel(
                u32::from(x),
                u32::from(y),
                image::Rgb([v, v.saturating_sub(5), v.saturating_add(5)]),
            );
        }
    }
    let mut photo_png = Vec::new();
    image::DynamicImage::ImageRgb8(photo)
        .write_to(&mut Cursor::new(&mut photo_png), image::ImageFormat::Png)
        .unwrap();
    let enc_photo = encode_figure(&photo_png, false, FigureColor::Grayscale, 1400).unwrap();
    assert_eq!(
        enc_photo.ext, "jpg",
        "noisy photographic gradient should encode as grayscale JPEG"
    );
    assert_eq!(enc_photo.media_type, "image/jpeg");
    assert_eq!(
        &enc_photo.bytes[..2],
        &[0xFF, 0xD8],
        "valid JPEG SOI header"
    );
}

#[test]
fn cover_png_is_deterministic_1072x1448_4bit_under_25kb() {
    let meta = PaperMeta {
        id: DocumentId::Arxiv(ArxivId::parse("1706.03762").unwrap()),
        title: "Attention Is All You Need".into(),
        authors: vec![
            "Ashish Vaswani".into(),
            "Noam Shazeer".into(),
            "Niki Parmar".into(),
            "Jakob Uszkoreit".into(),
            "Llion Jones".into(),
            "Aidan N. Gomez".into(),
            "Łukasz Kaiser".into(),
            "Illia Polosukhin".into(),
        ],
        abstract_text: String::new(),
        published: Some("2017-06-12".into()),
        primary_category: Some("cs.CL".into()),
    };
    let cover1 = make_cover_png(&meta).expect("cover should render");
    let cover2 = make_cover_png(&meta).expect("cover should be deterministic");
    assert_eq!(cover1, cover2, "cover PNG bytes must be deterministic");
    assert!(
        cover1.len() <= 25 * 1024,
        "cover PNG should be <= 25 KB, got {} bytes",
        cover1.len()
    );
    let (info, pixels) = decode_png_ihdr_and_pixels(&cover1);
    assert_eq!(info.width, 1072);
    assert_eq!(info.height, 1448);
    assert_eq!(info.color_type, png::ColorType::Grayscale);
    assert_eq!(info.bit_depth, png::BitDepth::Four);
    let dark = count_dark_gray4_pixels(&info, &pixels);
    assert!(
        dark > 100_000,
        "cover should have banner + title ink, got {dark} dark pixels"
    );
}

fn crc32_ieee(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}
