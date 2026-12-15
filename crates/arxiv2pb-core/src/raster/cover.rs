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
    write_header_banner(&mut x, meta.arxiv_id.as_str(), &margin_s);

    let y = write_title_block(&mut x, &meta.title, &margin_s);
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

fn write_header_banner(x: &mut XmlBuilder, arxiv_id: &str, margin_s: &str) {
    x.open(
        "svg",
        &[
            ("xmlns", "http://www.w3.org/2000/svg"),
            ("width", "1072"),
            ("height", "1448"),
            ("viewBox", "0 0 1072 1448"),
        ],
    );
    x.empty(
        "rect",
        &[
            ("x", "0"),
            ("y", "0"),
            ("width", "1072"),
            ("height", "1448"),
            ("fill", "#ffffff"),
        ],
    );
    x.empty(
        "rect",
        &[
            ("x", "0"),
            ("y", "0"),
            ("width", "1072"),
            ("height", "150"),
            ("fill", "#000000"),
        ],
    );
    x.elem(
        "text",
        &[
            ("x", margin_s),
            ("y", "96"),
            ("font-family", "ArxivSans"),
            ("font-weight", "bold"),
            ("font-size", "48"),
            ("fill", "#ffffff"),
        ],
        &format!("arXiv:{arxiv_id}"),
    );
}

fn write_title_block(x: &mut XmlBuilder, raw_title: &str, margin_s: &str) -> u32 {
    let clean = collapse_ws(raw_title);
    let size: u32 = match clean.chars().count() {
        0..=69 => 72,
        70..=139 => 58,
        _ => 48,
    };
    let size_s = size.to_string();
    let step = ((size as f32) * 1.28).round() as u32;
    let mut y = 240 + size;
    for line in wrap_text(&clean, size as f32, CONTENT_W, 8) {
        let y_s = y.to_string();
        x.elem(
            "text",
            &[
                ("x", margin_s),
                ("y", &y_s),
                ("font-family", "ArxivSerif"),
                ("font-weight", "bold"),
                ("font-size", &size_s),
                ("fill", "#000000"),
            ],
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
        let y_s = y.to_string();
        x.elem(
            "text",
            &[
                ("x", margin_s),
                ("y", &y_s),
                ("font-family", "ArxivSerif"),
                ("font-size", "38"),
                ("fill", "#333333"),
            ],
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
        .filter(|s| !s.is_empty())
        .collect();
    if !parts.is_empty() {
        x.elem(
            "text",
            &[
                ("x", margin_s),
                ("y", "1360"),
                ("font-family", "ArxivSans"),
                ("font-size", "36"),
                ("fill", "#444444"),
            ],
            &parts.join(" · "),
        );
    }
}

fn collapse_ws(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn format_authors(authors: &[String]) -> String {
    let clean: Vec<String> = authors
        .iter()
        .map(|a| collapse_ws(a))
        .filter(|a| !a.is_empty())
        .collect();
    if clean.len() <= 8 {
        clean.join(", ")
    } else {
        let mut head = clean[..7].join(", ");
        let _ = write!(head, ", and {} more", clean.len() - 7);
        head
    }
}

fn estimate_text_width(text: &str, font_size: f32) -> f32 {
    let units: f32 = text
        .chars()
        .map(|ch| match ch {
            ' ' => 0.28,
            'i' | 'l' | 'I' | 'j' | 't' | 'f' | 'r' | '.' | ',' | ':' | ';' | '!' | '\'' => 0.34,
            'M' | 'W' | 'm' | 'w' | '@' | '—' => 0.80,
            c if c.is_uppercase() => 0.66,
            _ => 0.54,
        })
        .sum();
    units * font_size
}

fn wrap_text(text: &str, font_size: f32, max_width: f32, max_lines: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let candidate = if current.is_empty() {
            word.to_owned()
        } else {
            format!("{current} {word}")
        };
        if estimate_text_width(&candidate, font_size) <= max_width || current.is_empty() {
            current = candidate;
        } else {
            lines.push(std::mem::replace(&mut current, word.to_owned()));
            if lines.len() >= max_lines {
                if let Some(last) = lines.last_mut() {
                    last.push('…');
                }
                return lines;
            }
        }
    }
    if !current.is_empty() && lines.len() < max_lines {
        lines.push(current);
    }
    lines
}
