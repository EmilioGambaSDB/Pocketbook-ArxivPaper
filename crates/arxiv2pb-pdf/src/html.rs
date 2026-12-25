//! Direct `unpdf` AST to semantic XHTML 5-compatible HTML5 renderer (no Markdown round-trip).

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

use unpdf::model::ListStyle;
use unpdf::{Block, ListInfo, Paragraph};

use crate::html_inline::{push_xml_escaped, render_inlines, render_table};

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListKind {
    Ul,
    Ol,
}

impl ListKind {
    const fn open_tag(self) -> &'static str {
        match self {
            Self::Ul => "ul",
            Self::Ol => "ol",
        }
    }

    const fn close_tag(self) -> &'static str {
        match self {
            Self::Ul => "</ul>\n",
            Self::Ol => "</ol>\n",
        }
    }
}

/// Incremental HTML5 builder tracking open `<section>` chapters and valid nested `<ul>`/`<ol>` stacks.
pub(crate) struct HtmlBuilder {
    buf: String,
    section_open: bool,
    lists: Vec<(ListKind, u8)>,
}

impl HtmlBuilder {
    pub(crate) fn new(title: &str) -> Self {
        let mut buf = String::with_capacity(8192);
        buf.push_str("<!DOCTYPE html><html lang=\"en\"><head><meta charset=\"UTF-8\"/><title>");
        push_xml_escaped(&mut buf, title);
        buf.push_str("</title></head><body><article>\n");
        Self {
            buf,
            section_open: false,
            lists: Vec::new(),
        }
    }

    pub(crate) fn render_block(
        &mut self,
        block: &Block,
        page_images: &HashMap<String, String>,
        used_images: &mut HashSet<String>,
    ) {
        match block {
            Block::Paragraph(p) => self.render_paragraph(p, page_images, used_images),
            Block::Table(t) => {
                self.close_lists();
                render_table(&mut self.buf, t, page_images, used_images);
            }
            Block::Image {
                resource_id,
                alt_text,
                ..
            } => {
                if let Some(key) = page_images.get(resource_id) {
                    self.close_lists();
                    used_images.insert(key.clone());
                    let alt = alt_text.as_deref().unwrap_or("figure");
                    self.buf.push_str("<figure><img src=\"");
                    push_xml_escaped(&mut self.buf, key);
                    self.buf.push_str("\" alt=\"");
                    push_xml_escaped(&mut self.buf, alt);
                    self.buf.push_str("\"/></figure>\n");
                }
            }
            Block::Code { content } => {
                if !content.trim().is_empty() {
                    self.close_lists();
                    self.buf.push_str("<pre><code>");
                    push_xml_escaped(&mut self.buf, content);
                    self.buf.push_str("</code></pre>\n");
                }
            }
            Block::HorizontalRule | Block::SectionBreak => {
                self.close_lists();
                self.buf.push_str("<hr/>\n");
            }
            Block::PageBreak => {}
            Block::Raw { content } => {
                if !content.trim().is_empty() {
                    self.close_lists();
                    self.buf.push_str("<p>");
                    push_xml_escaped(&mut self.buf, content);
                    self.buf.push_str("</p>\n");
                }
            }
        }
    }

    pub(crate) fn finish(mut self) -> String {
        self.close_lists();
        self.close_section();
        self.buf.push_str("</article></body></html>\n");
        self.buf
    }

    fn render_paragraph(
        &mut self,
        p: &Paragraph,
        page_images: &HashMap<String, String>,
        used_images: &mut HashSet<String>,
    ) {
        let mut inner = String::new();
        render_inlines(&p.content, &mut inner, page_images, used_images);
        if inner.trim().is_empty() {
            return;
        }
        if let Some(level) = p.style.heading_level {
            let lvl = level.clamp(1, 6);
            self.close_lists();
            if lvl <= 2 {
                self.close_section();
                self.buf.push_str("<section>\n");
                self.section_open = true;
            }
            let _ = writeln!(self.buf, "<h{lvl}>{inner}</h{lvl}>");
            return;
        }
        if let Some(info) = p.style.list_info.as_ref() {
            self.open_list_item(info);
            self.buf.push_str(&inner);
            return;
        }
        self.close_lists();
        let _ = writeln!(self.buf, "<p>{inner}</p>");
    }

    fn open_list_item(&mut self, info: &ListInfo) {
        let (kind, start) = match &info.style {
            ListStyle::Unordered { .. } => (ListKind::Ul, None),
            ListStyle::Ordered { start, .. } => (ListKind::Ol, (*start > 1).then_some(*start)),
        };
        let level = info.level;
        while let Some(&(_, top_level)) = self.lists.last() {
            if top_level > level {
                self.pop_list();
            } else {
                break;
            }
        }
        if let Some(&(top_kind, top_level)) = self.lists.last()
            && top_level == level
        {
            if top_kind == kind {
                self.buf.push_str("</li>\n<li>");
                return;
            }
            self.pop_list();
        }
        self.lists.push((kind, level));
        self.buf.push('<');
        self.buf.push_str(kind.open_tag());
        if let Some(n) = start {
            let _ = write!(self.buf, " start=\"{n}\"");
        }
        self.buf.push_str(">\n<li>");
    }

    fn pop_list(&mut self) {
        if let Some((kind, _)) = self.lists.pop() {
            self.buf.push_str("</li>\n");
            self.buf.push_str(kind.close_tag());
        }
    }

    fn close_lists(&mut self) {
        while !self.lists.is_empty() {
            self.pop_list();
        }
    }

    fn close_section(&mut self) {
        if self.section_open {
            self.buf.push_str("</section>\n");
            self.section_open = false;
        }
    }
}
