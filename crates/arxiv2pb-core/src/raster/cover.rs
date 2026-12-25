//! Deterministic high-contrast 1072x1448 4-bit grayscale PNG cover generator using embedded OFL fonts.

use std::fmt::Write as _;

use crate::dom::XmlBuilder;
use crate::model::PaperMeta;
use crate::raster::{RasterError, svg_to_gray4_png};

const COVER_W: u32 = 1072;
const COVER_H: u32 = 1448;
const MARGIN: u32 = 80;
const CONTENT_W: f32 = (COVER_W - 2 * MARGIN) as f32;

/// Generates a deterministic, high-contrast `1072×1448` 4-bit grayscale PNG cover for PocketBook shelves.
pub fn make_cover_png(meta: &PaperMeta) -> Result<Vec<u8>, RasterError> {
    svg_to_gray4_png(&build_cover_svg(meta), COVER_W, COVER_H)
}

fn build_cover_svg(meta: &PaperMeta) -> String {
    let mut x = XmlBuilder::with_capacity(4096);
    let margin_s = MARGIN.to_string();
    let rule_x2 = (COVER_W - MARGIN).to_string();
    let banner = meta.id.banner_label();
    write_header_banner(&mut x, &banner, &margin_s);

    let y = write_title_block(&mut x, &meta.title, meta.id.fallback_title(), &margin_s);
    let y_s = y.to_string();
    x.empty(
        "line",
        &[
            ("x1", &margin_s),
            ("y1", &y_s),
            ("x2", &rule_x2),
            ("y2", &y_s),
            ("stroke", "#000000"),
            ("stroke-width", "4"),
        ],
    );

    write_authors_block(&mut x, &meta.authors, &margin_s, y + 80);
    write_footer_line(&mut x, meta, &margin_s);
    x.close("svg");
    x.into_string()
}

#[derive(Clone, Copy)]
struct TextStyle(&'static str, u32, bool, &'static str);

fn put_text(x: &mut XmlBuilder, margin_s: &str, y: u32, st: TextStyle, text: &str) {
    let (y_s, sz_s) = (y.to_string(), st.1.to_string());
    let wt = if st.2 { "bold" } else { "normal" };
    x.elem(
        "text",
        &[
            ("x", margin_s),
            ("y", &y_s),
            ("font-family", st.0),
            ("font-weight", wt),
            ("font-size", &sz_s),
            ("fill", st.3),
        ],
        text,
    );
}

fn write_header_banner(x: &mut XmlBuilder, banner: &str, margin_s: &str) {
    let dims = [
        ("xmlns", "http://www.w3.org/2000/svg"),
        ("width", "1072"),
        ("height", "1448"),
        ("viewBox", "0 0 1072 1448"),
    ];
    let bg = [
        ("x", "0"),
        ("y", "0"),
        ("width", "1072"),
        ("height", "1448"),
        ("fill", "#ffffff"),
    ];
    let bar = [
        ("x", "0"),
        ("y", "0"),
        ("width", "1072"),
        ("height", "150"),
        ("fill", "#000000"),
    ];
    x.open("svg", &dims).empty("rect", &bg).empty("rect", &bar);
    put_text(
        x,
        margin_s,
        96,
        TextStyle("ArxivSans", 48, true, "#ffffff"),
        banner,
    );
}

fn write_title_block(x: &mut XmlBuilder, raw_title: &str, fallback: &str, margin_s: &str) -> u32 {
    let src = if crate::dom::has_visible_xml_text(raw_title) {
        raw_title
    } else {
        fallback
    };
    let clean = collapse_ws(src);
    let size: u32 = match clean.chars().count() {
        0..=69 => 72,
        70..=139 => 58,
        _ => 48,
    };
    let (step, mut y) = (((size as f32) * 1.28).round() as u32, 240 + size);
    for line in wrap_text(&clean, size as f32, CONTENT_W, 8) {
        put_text(
            x,
            margin_s,
            y,
            TextStyle("ArxivSerif", size, true, "#000000"),
            &line,
        );
        y += step;
    }
    y.saturating_sub(step / 3) + 46
}

fn write_authors_block(x: &mut XmlBuilder, authors: &[String], margin_s: &str, mut y: u32) {
    let author_text = format_authors(authors);
    if author_text.is_empty() {
        return;
    }
    for line in wrap_text(&author_text, 38.0, CONTENT_W, 6) {
        if y > COVER_H - 180 {
            break;
        }
        put_text(
            x,
            margin_s,
            y,
            TextStyle("ArxivSerif", 38, false, "#333333"),
            &line,
        );
        y += 54;
    }
}

fn write_footer_line(x: &mut XmlBuilder, meta: &PaperMeta, margin_s: &str) {
    let parts: Vec<&str> = [meta.primary_category.as_deref(), meta.published.as_deref()]
        .into_iter()
        .flatten()
        .map(str::trim)
        .filter(|s| crate::dom::has_visible_xml_text(s))
        .collect();
    if !parts.is_empty()
        && let Some(line) = wrap_text(&parts.join(" · "), 36.0, CONTENT_W, 1)
            .into_iter()
            .next()
    {
        put_text(
            x,
            margin_s,
            1360,
            TextStyle("ArxivSans", 36, false, "#444444"),
            &line,
        );
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_authors(authors: &[String]) -> String {
    let (mut head, mut total) = (Vec::with_capacity(8), 0usize);
    for raw in authors
        .iter()
        .filter(|a| crate::dom::has_visible_xml_text(a))
    {
        total += 1;
        if head.len() < 8 {
            head.push(collapse_ws(raw));
        }
    }
    if total <= 8 {
        return head.join(", ");
    }
    let mut out = head[..7].join(", ");
    let _ = write!(out, ", and {} more", total - 7);
    out
}

fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    text.chars()
        .map(|ch| match ch {
            ' ' => 0.28,
            'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => 0.34,
            'M' | 'W' | 'm' | 'w' | '@' | '—' => 0.80,
            c if c.is_uppercase() => 0.66,
            _ => 0.54,
        })
        .sum::<f32>()
        * font_size
}

fn split_long_word(word: &str, font_size: f32, max_width: f32) -> Vec<String> {
    let (mut chunks, mut cur) = (Vec::new(), String::new());
    for ch in word.chars() {
        let mut cand = cur.clone();
        cand.push(ch);
        if !cur.is_empty() && estimate_text_width(&cand, font_size) > max_width {
            chunks.push(std::mem::take(&mut cur));
        }
        cur.push(ch);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    chunks
}

fn wrap_text(text: &str, font_size: f32, max_width: f32, max_lines: usize) -> Vec<String> {
    let (mut lines, mut current) = (Vec::new(), String::new());
    for word in text
        .split_whitespace()
        .flat_map(|w| split_long_word(w, font_size, max_width))
    {
        let candidate = if current.is_empty() {
            word.clone()
        } else {
            format!("{current} {word}")
        };
        if estimate_text_width(&candidate, font_size) <= max_width || current.is_empty() {
            current = candidate;
            continue;
        }
        lines.push(std::mem::replace(&mut current, word));
        if lines.len() >= max_lines {
            if let Some(last) = lines.last_mut() {
                while !last.is_empty()
                    && estimate_text_width(last, font_size) + font_size * 0.6 > max_width
                {
                    last.pop();
                }
                last.push('…');
            }
            return lines;
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}
