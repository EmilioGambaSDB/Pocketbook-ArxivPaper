//! EPUB 3.3 OPF package document (`content.opf`).

use std::io::{Seek, Write};

use crate::dom::XmlBuilder;
use crate::model::{ConvertError, PaperMeta};
use crate::passes::ChapterXhtml;

use super::nav::{build_nav_xhtml, build_toc_ncx};
use super::{EpubArchive, ManifestAsset};

pub(super) const CONTAINER_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">
  <rootfiles>
    <rootfile full-path="EPUB/content.opf" media-type="application/oebps-package+xml"/>
  </rootfiles>
</container>
"#;

pub(super) const COVER_XHTML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE html>
<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="en" lang="en">
<head>
<meta charset="UTF-8"/>
<title>Cover</title>
<link rel="stylesheet" type="text/css" href="style/paper.css"/>
</head>
<body class="cover-page">
<div class="cover"><img src="images/cover.png" alt="Cover"/></div>
</body>
</html>
"#;

pub(crate) fn write_chapters_and_package<W: Write + Seek>(
    archive: &mut EpubArchive<W>,
    meta: &PaperMeta,
    include_cover: bool,
    chapters: &[ChapterXhtml],
) -> Result<(), ConvertError> {
    for ch in chapters {
        archive.write_entry(&format!("EPUB/{}", ch.file_name), ch.xhtml.as_bytes(), true)?;
    }
    archive.write_entry("EPUB/nav.xhtml", build_nav_xhtml(chapters).as_bytes(), true)?;
    archive.write_entry(
        "EPUB/toc.ncx",
        build_toc_ncx(meta, chapters).as_bytes(),
        true,
    )?;
    let opf = build_content_opf(meta, include_cover, chapters, &archive.assets);
    archive.write_entry("EPUB/content.opf", opf.as_bytes(), true)
}

fn build_content_opf(
    meta: &PaperMeta,
    include_cover: bool,
    chapters: &[ChapterXhtml],
    assets: &[ManifestAsset],
) -> String {
    let mut x = XmlBuilder::with_capacity(4096);
    x.raw("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    x.open(
        "package",
        &[
            ("xmlns", "http://www.idpf.org/2007/opf"),
            ("version", "3.0"),
            ("unique-identifier", "bookid"),
        ],
    )
    .raw("\n");
    write_opf_metadata(&mut x, meta, include_cover);
    write_opf_manifest(&mut x, include_cover, chapters, assets);
    write_opf_spine(&mut x, include_cover, chapters.len());
    x.close("package").raw("\n");
    x.into_string()
}

fn write_opf_metadata(x: &mut XmlBuilder, meta: &PaperMeta, include_cover: bool) {
    let bookid = meta.id.identifier_uri();
    let title = if crate::dom::has_visible_xml_text(&meta.title) {
        meta.title.as_str()
    } else {
        meta.id.fallback_title()
    };
    let iso_date = meta.published.as_deref().and_then(valid_iso_date);
    let modified = iso_date.map_or_else(
        || "2025-01-01T00:00:00Z".to_owned(),
        |d| format!("{d}T00:00:00Z"),
    );

    x.open(
        "metadata",
        &[("xmlns:dc", "http://purl.org/dc/elements/1.1/")],
    )
    .raw("\n");
    indented_elem(x, "dc:identifier", &[("id", "bookid")], &bookid);
    indented_elem(x, "dc:title", &[], title);
    indented_elem(x, "dc:language", &[], "en");
    for author in meta
        .authors
        .iter()
        .map(|a| a.trim())
        .filter(|a| crate::dom::has_visible_xml_text(a))
    {
        indented_elem(x, "dc:creator", &[], author);
    }
    if crate::dom::has_visible_xml_text(&meta.abstract_text) {
        indented_elem(x, "dc:description", &[], meta.abstract_text.trim());
    }
    if let Some(d) = iso_date {
        indented_elem(x, "dc:date", &[], d);
    }
    if let Some(source_url) = meta.id.abs_url() {
        indented_elem(x, "dc:source", &[], &source_url);
    }
    if let Some(publisher) = meta.id.publisher() {
        indented_elem(x, "dc:publisher", &[], publisher);
    }
    if let Some(cat) = meta
        .primary_category
        .as_deref()
        .map(str::trim)
        .filter(|c| crate::dom::has_visible_xml_text(c))
    {
        indented_elem(x, "dc:subject", &[], cat);
    }
    indented_elem(x, "meta", &[("property", "dcterms:modified")], &modified);
    indented_empty(
        x,
        "meta",
        &[
            ("name", "generator"),
            ("content", concat!("arxiv2pb ", env!("CARGO_PKG_VERSION"))),
        ],
    );
    if include_cover {
        indented_empty(x, "meta", &[("name", "cover"), ("content", "cover-img")]);
    }
    x.close("metadata").raw("\n");
}

fn write_opf_manifest(
    x: &mut XmlBuilder,
    include_cover: bool,
    chapters: &[ChapterXhtml],
    assets: &[ManifestAsset],
) {
    x.open("manifest", &[]).raw("\n");
    for (id, href, mime, props) in [
        ("nav", "nav.xhtml", "application/xhtml+xml", Some("nav")),
        ("ncx", "toc.ncx", "application/x-dtbncx+xml", None),
        ("style", "style/paper.css", "text/css", None),
    ] {
        write_item(x, id, href, mime, props);
    }
    if include_cover {
        write_item(
            x,
            "cover-img",
            "images/cover.png",
            "image/png",
            Some("cover-image"),
        );
        write_item(x, "cover", "cover.xhtml", "application/xhtml+xml", None);
    }
    for (idx, ch) in chapters.iter().enumerate() {
        let props = match (ch.has_mathml, ch.has_svg) {
            (true, true) => Some("mathml svg"),
            (true, false) => Some("mathml"),
            (false, true) => Some("svg"),
            (false, false) => None,
        };
        write_item(
            x,
            &format!("ch{idx}"),
            &ch.file_name,
            "application/xhtml+xml",
            props,
        );
    }
    for asset in assets {
        write_item(x, &asset.id, &asset.href, asset.media_type, None);
    }
    x.close("manifest").raw("\n");
}

fn write_opf_spine(x: &mut XmlBuilder, include_cover: bool, chapter_count: usize) {
    x.open("spine", &[("toc", "ncx")]).raw("\n");
    if include_cover {
        indented_empty(x, "itemref", &[("idref", "cover")]);
    }
    indented_empty(x, "itemref", &[("idref", "nav")]);
    for idx in 0..chapter_count {
        indented_empty(x, "itemref", &[("idref", &format!("ch{idx}"))]);
    }
    x.close("spine").raw("\n");
}

fn write_item(x: &mut XmlBuilder, id: &str, href: &str, media_type: &str, props: Option<&str>) {
    let mut attrs = vec![("id", id), ("href", href), ("media-type", media_type)];
    if let Some(p) = props {
        attrs.push(("properties", p));
    }
    indented_empty(x, "item", &attrs);
}

fn indented_elem(x: &mut XmlBuilder, tag: &str, attrs: &[(&str, &str)], text: &str) {
    x.raw("  ").elem(tag, attrs, text).raw("\n");
}

fn indented_empty(x: &mut XmlBuilder, tag: &str, attrs: &[(&str, &str)]) {
    x.raw("  ").empty(tag, attrs).raw("\n");
}

fn valid_iso_date(raw: &str) -> Option<&str> {
    let s = raw.trim();
    let b = s.as_bytes();
    let tail_ok = b.len() == 10 || (b.len() > 10 && b[10] == b'T');
    if !tail_ok
        || !b[0..4].iter().all(u8::is_ascii_digit)
        || b[4] != b'-'
        || !b[5..7].iter().all(u8::is_ascii_digit)
        || b[7] != b'-'
        || !b[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let year: u32 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let leap = (year.is_multiple_of(4) && !year.is_multiple_of(100)) || year.is_multiple_of(400);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    (year >= 1 && (1..=max_day).contains(&day)).then(|| &s[..10])
}
