//! EPUB 3.3 navigation documents (`nav.xhtml` and legacy `toc.ncx`).

use crate::dom::{XmlBuilder, has_visible_xml_text};
use crate::model::PaperMeta;
use crate::passes::ChapterXhtml;

pub(crate) fn build_nav_xhtml(chapters: &[ChapterXhtml]) -> String {
    let mut x = XmlBuilder::with_capacity(2048);
    x.raw("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE html>\n");
    x.open(
        "html",
        &[
            ("xmlns", "http://www.w3.org/1999/xhtml"),
            ("xmlns:epub", "http://www.idpf.org/2007/ops"),
            ("xml:lang", "en"),
            ("lang", "en"),
        ],
    );
    x.raw("\n<head>\n<meta charset=\"UTF-8\"/>\n<title>Table of Contents</title>\n<link rel=\"stylesheet\" type=\"text/css\" href=\"style/paper.css\"/>\n</head>\n<body>\n");
    x.open("nav", &[("epub:type", "toc"), ("id", "toc")])
        .raw("\n");
    x.elem("h1", &[], "Table of Contents").raw("\n");
    x.open("ol", &[]).raw("\n");
    for ch in chapters {
        x.raw("  ")
            .open("li", &[])
            .elem("a", &[("href", &ch.file_name)], chapter_label(ch))
            .close("li")
            .raw("\n");
    }
    x.close("ol")
        .raw("\n")
        .close("nav")
        .raw("\n</body>\n</html>\n");
    x.into_string()
}

pub(crate) fn build_toc_ncx(meta: &PaperMeta, chapters: &[ChapterXhtml]) -> String {
    let mut x = XmlBuilder::with_capacity(2048);
    let uid = format!("arxiv:{}", meta.arxiv_id.as_str());
    let doc_title = if has_visible_xml_text(&meta.title) {
        meta.title.as_str()
    } else {
        meta.arxiv_id.as_str()
    };
    x.raw("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x.open(
        "ncx",
        &[
            ("xmlns", "http://www.daisy.org/z3986/2005/ncx/"),
            ("version", "2005-1"),
        ],
    )
    .raw("\n");
    x.open("head", &[]).raw("\n");
    for (name, content) in [
        ("dtb:uid", uid.as_str()),
        ("dtb:depth", "1"),
        ("dtb:totalPageCount", "0"),
        ("dtb:maxPageNumber", "0"),
    ] {
        x.raw("  ")
            .empty("meta", &[("name", name), ("content", content)])
            .raw("\n");
    }
    x.close("head").raw("\n");
    x.open("docTitle", &[])
        .elem("text", &[], doc_title)
        .close("docTitle")
        .raw("\n");
    x.open("navMap", &[]).raw("\n");
    for (idx, ch) in chapters.iter().enumerate() {
        let order = (idx + 1).to_string();
        let np_id = format!("np-{order}");
        x.raw("  ")
            .open("navPoint", &[("id", &np_id), ("playOrder", &order)])
            .open("navLabel", &[])
            .elem("text", &[], chapter_label(ch))
            .close("navLabel")
            .empty("content", &[("src", &ch.file_name)])
            .close("navPoint")
            .raw("\n");
    }
    x.close("navMap").raw("\n").close("ncx").raw("\n");
    x.into_string()
}

fn chapter_label(ch: &ChapterXhtml) -> &str {
    if has_visible_xml_text(&ch.title) {
        ch.title.as_str()
    } else {
        "Section"
    }
}
