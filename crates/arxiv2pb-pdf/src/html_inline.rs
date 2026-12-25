//! Table, inline run, URL safety, and XML escaping helpers for `html.rs`.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use unpdf::{InlineContent, Table, TableRow, TextStyle};

pub(crate) fn render_table(
    buf: &mut String,
    table: &Table,
    page_images: &HashMap<String, String>,
    used_images: &mut HashSet<String>,
) {
    if table.rows.is_empty() {
        return;
    }
    let hdr = usize::from(table.header_rows).min(table.rows.len());
    buf.push_str("<table>\n");
    if let Some(cap) = table
        .caption
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        buf.push_str("<caption>");
        push_xml_escaped(buf, cap);
        buf.push_str("</caption>\n");
    }
    if hdr > 0 {
        buf.push_str("<thead>\n");
        for row in &table.rows[..hdr] {
            render_table_row(buf, row, true, page_images, used_images);
        }
        buf.push_str("</thead>\n");
    }
    if hdr < table.rows.len() {
        buf.push_str("<tbody>\n");
        for row in &table.rows[hdr..] {
            render_table_row(buf, row, false, page_images, used_images);
        }
        buf.push_str("</tbody>\n");
    }
    buf.push_str("</table>\n");
}

fn render_table_row(
    buf: &mut String,
    row: &TableRow,
    in_thead: bool,
    page_images: &HashMap<String, String>,
    used_images: &mut HashSet<String>,
) {
    buf.push_str("<tr>");
    let cell_tag = if in_thead || row.is_header {
        "th"
    } else {
        "td"
    };
    for cell in &row.cells {
        buf.push('<');
        buf.push_str(cell_tag);
        if cell.rowspan > 1 {
            let _ = write!(buf, " rowspan=\"{}\"", cell.rowspan);
        }
        if cell.colspan > 1 {
            let _ = write!(buf, " colspan=\"{}\"", cell.colspan);
        }
        buf.push('>');
        if cell.content.len() == 1 {
            render_inlines(&cell.content[0].content, buf, page_images, used_images);
        } else {
            for p in &cell.content {
                let mut inner = String::new();
                render_inlines(&p.content, &mut inner, page_images, used_images);
                if !inner.trim().is_empty() {
                    let _ = write!(buf, "<p>{inner}</p>");
                }
            }
        }
        let _ = write!(buf, "</{cell_tag}>");
    }
    buf.push_str("</tr>\n");
}

pub(crate) fn render_inlines(
    inlines: &[InlineContent],
    out: &mut String,
    page_images: &HashMap<String, String>,
    used_images: &mut HashSet<String>,
) {
    for item in inlines {
        match item {
            InlineContent::Text(run) => render_styled_text(&run.text, &run.style, out),
            InlineContent::LineBreak => out.push_str("<br/>"),
            InlineContent::Link {
                text,
                url,
                title,
                style,
            } => {
                if let Some(safe) = safe_http_url(url) {
                    out.push_str("<a href=\"");
                    push_xml_escaped(out, safe);
                    out.push('"');
                    if let Some(t) = title.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                        out.push_str(" title=\"");
                        push_xml_escaped(out, t);
                        out.push('"');
                    }
                    out.push('>');
                    render_styled_text(text, style, out);
                    out.push_str("</a>");
                } else {
                    render_styled_text(text, style, out);
                }
            }
            InlineContent::Image {
                resource_id,
                alt_text,
            } => {
                if let Some(key) = page_images.get(resource_id) {
                    used_images.insert(key.clone());
                    let alt = alt_text.as_deref().unwrap_or("figure");
                    out.push_str("<img src=\"");
                    push_xml_escaped(out, key);
                    out.push_str("\" alt=\"");
                    push_xml_escaped(out, alt);
                    out.push_str("\"/>");
                }
            }
        }
    }
}

fn render_styled_text(text: &str, style: &TextStyle, out: &mut String) {
    if text.is_empty() {
        return;
    }
    let tags = [
        (style.bold, "strong"),
        (style.italic, "em"),
        (style.underline, "u"),
        (style.strikethrough, "s"),
        (style.superscript, "sup"),
        (style.subscript, "sub"),
    ];
    for (enabled, tag) in tags {
        if enabled {
            let _ = write!(out, "<{tag}>");
        }
    }
    push_xml_escaped(out, text);
    for (enabled, tag) in tags.into_iter().rev() {
        if enabled {
            let _ = write!(out, "</{tag}>");
        }
    }
}

fn safe_http_url(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7F) {
        return None;
    }
    let after_scheme = if trimmed.len() >= 7
        && trimmed.is_char_boundary(7)
        && trimmed[..7].eq_ignore_ascii_case("http://")
    {
        &trimmed[7..]
    } else if trimmed.len() >= 8
        && trimmed.is_char_boundary(8)
        && trimmed[..8].eq_ignore_ascii_case("https://")
    {
        &trimmed[8..]
    } else {
        return None;
    };
    let authority = after_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(after_scheme);
    if authority.is_empty() || authority.contains(['@', '\\']) || authority.starts_with(':') {
        return None;
    }
    Some(trimmed)
}

pub(crate) fn push_xml_escaped(out: &mut String, s: &str) {
    for ch in s.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            c if c < ' ' && !matches!(c, '\t' | '\n' | '\r') => {}
            c => out.push(c),
        }
    }
}
