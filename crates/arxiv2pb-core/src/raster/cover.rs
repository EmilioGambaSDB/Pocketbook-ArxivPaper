//! Deterministic high-contrast 1072x1448 4-bit grayscale PNG cover generator using embedded OFL fonts.

use std::fmt::Write as _;

use crate::html::arena::push_xml_text;
use crate::model::PaperMeta;
use crate::raster::{RasterError, svg_to_gray4_png_with_compression};

const COVER_W: u32 = 1072;
const COVER_H: u32 = 1448;
const MARGIN: u32 = 80;
const CONTENT_W: f32 = (COVER_W - 2 * MARGIN) as f32;

/// Generates a deterministic, high-contrast `1072×1448` 4-bit grayscale PNG cover for PocketBook shelves.
pub fn make_cover_png(meta: &PaperMeta) -> Result<Vec<u8>, RasterError> {
    let svg = build_cover_svg(meta);
    svg_to_gray4_png_with_compression(&svg, COVER_W, COVER_H, png::Compression::Balanced)
}

fn build_cover_svg(meta: &PaperMeta) -> String {
    let mut svg = String::with_capacity(4096);
    svg.push_str(r#"<svg xmlns="http://www.w3.org/2000/svg" width="1072" height="1448" viewBox="0 0 1072 1448">"#);
    // Pure white page background + high-contrast top black header banner.
    svg.push_str(r##"<rect x="0" y="0" width="1072" height="1448" fill="#ffffff"/>"##);
    svg.push_str(r##"<rect x="0" y="0" width="1072" height="150" fill="#000000"/>"##);

    // Header arXiv ID label.
    svg.push_str(
        r##"<text x="80" y="96" font-family="ArxivSans" font-weight="bold" font-size="48" fill="#ffffff">arXiv:"##,
    );
    push_xml_text(&mut svg, meta.arxiv_id.as_str());
    svg.push_str("</text>");

    // Title block.
    let title_clean = collapse_ws(&meta.title);
    let title_size: u32 = if title_clean.chars().count() < 70 {
        72
    } else if title_clean.chars().count() < 140 {
        58
    } else {
        48
    };
    let title_lines = wrap_text(&title_clean, title_size as f32, CONTENT_W, 8);
    let line_step = ((title_size as f32) * 1.28).round() as u32;
    let mut y = 240 + title_size;

    for line in &title_lines {
        let _ = write!(
            svg,
            r##"<text x="{MARGIN}" y="{y}" font-family="ArxivSerif" font-weight="bold" font-size="{title_size}" fill="#000000">"##
        );
        push_xml_text(&mut svg, line);
        svg.push_str("</text>");
        y += line_step;
    }

    // Divider rule.
    y = y.saturating_sub(line_step / 3) + 46;
    let rule_x2 = COVER_W - MARGIN;
    let _ = write!(
        svg,
        r##"<line x1="{MARGIN}" y1="{y}" x2="{rule_x2}" y2="{y}" stroke="#000000" stroke-width="4"/>"##
    );

    // Authors block (show up to 8 authors so papers like 1706.03762 list every author cleanly).
    y += 80;
    let author_text = format_authors(&meta.authors);
    if !author_text.is_empty() {
        let author_size = 38u32;
        let author_lines = wrap_text(&author_text, author_size as f32, CONTENT_W, 6);
        for line in &author_lines {
            if y > COVER_H - 180 {
                break;
            }
            let _ = write!(
                svg,
                r##"<text x="{MARGIN}" y="{y}" font-family="ArxivSerif" font-size="{author_size}" fill="#333333">"##
            );
            push_xml_text(&mut svg, line);
            svg.push_str("</text>");
            y += 54;
        }
    }

    // Footer metadata line.
    let mut footer_parts: Vec<&str> = Vec::new();
    if let Some(cat) = meta
        .primary_category
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        footer_parts.push(cat.trim());
    }
    if let Some(pub_date) = meta.published.as_deref().filter(|s| !s.trim().is_empty()) {
        footer_parts.push(pub_date.trim());
    }
    if !footer_parts.is_empty() {
        let footer = footer_parts.join(" · ");
        svg.push_str(
            r##"<text x="80" y="1360" font-family="ArxivSans" font-size="36" fill="#444444">"##,
        );
        push_xml_text(&mut svg, &footer);
        svg.push_str("</text>");
    }

    svg.push_str("</svg>");
    svg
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

/// Conservative character-advance estimator for proportional serif/sans text wrapping.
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
    let mut lines: Vec<String> = Vec::new();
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
            let finished = std::mem::replace(&mut current, word.to_owned());
            lines.push(finished);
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
