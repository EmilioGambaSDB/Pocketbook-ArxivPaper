#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{Cursor, Read};
use std::sync::Mutex;

use arxiv2pb_core::dom::parse_html;
use arxiv2pb_core::passes::{extract_and_sanitize_with_mode, transform_and_serialize};
use arxiv2pb_core::raster::make_cover_png;
use arxiv2pb_core::{
    ConvertError, ConvertOptions, DocumentId, ExtractedMeta, FigureFetchError, FigureFetcher,
    HtmlRootMode, HtmlSource, LOCAL_BASE_SENTINEL, LocalDocKind, PaperMeta, SafeFilename,
    convert_html_to_epub_with_mode, extract_html_meta, fnv1a_64_hex,
};
use zip::ZipArchive;

const TINY_SVG: &[u8] = br##"<svg xmlns="http://www.w3.org/2000/svg" width="80" height="40" viewBox="0 0 80 40"><rect x="4" y="4" width="72" height="32" fill="#000000"/></svg>"##;

struct RecordingFetcher {
    seen_urls: Mutex<Vec<String>>,
    assets: HashMap<String, Vec<u8>>,
}

impl RecordingFetcher {
    fn new(assets: impl IntoIterator<Item = (&'static str, Vec<u8>)>) -> Self {
        Self {
            seen_urls: Mutex::new(Vec::new()),
            assets: assets.into_iter().map(|(k, v)| (k.to_owned(), v)).collect(),
        }
    }

    fn taken_urls(&self) -> Vec<String> {
        std::mem::take(&mut *self.seen_urls.lock().unwrap())
    }
}

impl FigureFetcher for RecordingFetcher {
    fn fetch_streaming(
        &self,
        urls: &[String],
        on_item: &mut dyn FnMut(usize, Result<Vec<u8>, FigureFetchError>),
    ) {
        *self.seen_urls.lock().unwrap() = urls.to_vec();
        for (idx, url) in urls.iter().enumerate() {
            let res = self
                .assets
                .get(url)
                .cloned()
                .ok_or_else(|| FigureFetchError::Failed(format!("missing: {url}")));
            on_item(idx, res);
        }
    }
}

fn tiny_png() -> Vec<u8> {
    let img = image::RgbImage::from_pixel(16, 16, image::Rgb([32, 32, 32]));
    let mut out = Vec::new();
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png)
        .unwrap();
    out
}

fn read_zip_text(archive: &mut ZipArchive<Cursor<Vec<u8>>>, name: &str) -> String {
    let mut entry = archive.by_name(name).expect("zip entry should exist");
    let mut out = String::new();
    entry.read_to_string(&mut out).unwrap();
    out
}

#[test]
fn local_document_id_and_filename_follow_contract() {
    let bytes = b"<html><body>Hello</body></html>";
    let expected_hex = fnv1a_64_hex(b"html", bytes);
    let id = DocumentId::local("My Paper/../2026..Report!!!", LocalDocKind::Html, bytes);

    assert_eq!(id.to_string(), "My-Paper.2026.Report");
    assert_eq!(
        id.identifier_uri(),
        format!("urn:arxiv2pb:local:html:{expected_hex}")
    );
    assert_eq!(id.banner_label(), "Local HTML");
    assert_eq!(id.fallback_title(), "My-Paper.2026.Report");
    assert_eq!(
        id.filename_fallback(),
        format!("My-Paper.2026.Report_{expected_hex}")
    );
    assert_eq!(id.disambiguator(), id.filename_fallback());
    assert_eq!(id.abs_url(), None);
    assert_eq!(id.publisher(), None);
    assert_eq!(id.arxiv_id(), None);

    let fallback = DocumentId::local("///...---", LocalDocKind::Pdf, b"pdf");
    assert_eq!(fallback.fallback_title(), "document");
    assert_eq!(fallback.banner_label(), "Local PDF");

    let overlong = DocumentId::local(&"a".repeat(120), LocalDocKind::Html, b"x");
    assert_eq!(overlong.fallback_title().len(), 80);

    let meta = PaperMeta {
        id,
        title: "Saved Field Note".into(),
        authors: Vec::new(),
        abstract_text: String::new(),
        published: Some("2026-04-12".into()),
        primary_category: None,
    };
    assert_eq!(
        SafeFilename::from_paper(&meta, "epub").as_str(),
        "local 2026 - Saved Field Note.epub"
    );
}

fn extract_root_tag(html: &str, meta: &PaperMeta) -> String {
    let mut dom = parse_html(html.as_bytes());
    let (root, base) = extract_and_sanitize_with_mode(
        &mut dom,
        LOCAL_BASE_SENTINEL,
        meta,
        HtmlRootMode::ArticleOrBody,
    )
    .unwrap();
    assert_eq!(base, LOCAL_BASE_SENTINEL);
    dom.element(root).unwrap().tag.clone()
}

#[test]
fn article_or_body_mode_selects_expected_roots_and_ignores_latexml_check() {
    let meta = PaperMeta {
        id: DocumentId::local("note", LocalDocKind::Html, b"note"),
        title: "Note".into(),
        authors: vec!["Ada Lovelace".into()],
        abstract_text: String::new(),
        published: None,
        primary_category: None,
    };

    let with_article = r#"<html><head><base href="http://evil.example/"></head><body>
      <noscript><article>Ignored noscript</article></noscript>
      <main><p>Main wrapper</p><article><p>Article body text</p></article></main>
    </body></html>"#;
    let mut dom = parse_html(with_article.as_bytes());
    assert!(matches!(
        extract_and_sanitize_with_mode(
            &mut dom,
            LOCAL_BASE_SENTINEL,
            &meta,
            HtmlRootMode::LatexMlOnly,
        ),
        Err(ConvertError::NotLatexMl)
    ));
    assert_eq!(extract_root_tag(with_article, &meta), "article");
    assert_eq!(
        extract_root_tag("<html><body><main><p>Main</p></main></body></html>", &meta),
        "main"
    );

    let with_body = "<html><body><p>Body only</p></body></html>";
    let mut dom_body = parse_html(with_body.as_bytes());
    let (body_root, _) = extract_and_sanitize_with_mode(
        &mut dom_body,
        LOCAL_BASE_SENTINEL,
        &meta,
        HtmlRootMode::ArticleOrBody,
    )
    .unwrap();
    assert_eq!(dom_body.element(body_root).unwrap().tag, "body");
    let chapters = transform_and_serialize(&mut dom_body, body_root, &meta, HtmlSource::LocalHtml);
    assert!(chapters[0].xhtml.contains("Local HTML") && !chapters[0].xhtml.contains("arXiv:"));

    let mut empty_dom = parse_html(b"");
    for c in empty_dom.children(empty_dom.document()) {
        empty_dom.remove(c);
    }
    assert!(matches!(
        extract_and_sanitize_with_mode(
            &mut empty_dom,
            LOCAL_BASE_SENTINEL,
            &meta,
            HtmlRootMode::ArticleOrBody,
        ),
        Err(ConvertError::NoContentRoot)
    ));
}

fn verify_local_epub_and_cover(meta: &PaperMeta, epub_bytes: Vec<u8>) {
    let cover = make_cover_png(meta).expect("local cover should render");
    assert_eq!(cover, make_cover_png(meta).expect("cover is deterministic"));
    let mut reader = png::Decoder::new(Cursor::new(&cover)).read_info().unwrap();
    let info = reader.info();
    assert_eq!((info.width, info.height), (1072, 1448));
    assert_eq!(info.color_type, png::ColorType::Grayscale);
    assert_eq!(info.bit_depth, png::BitDepth::Four);
    let mut frame = vec![0; reader.output_buffer_size().unwrap()];
    let out_info = reader.next_frame(&mut frame).unwrap();
    assert!(frame[..out_info.buffer_size()].iter().any(|&b| b != 0xFF));

    let mut archive = ZipArchive::new(Cursor::new(epub_bytes)).unwrap();
    let opf = read_zip_text(&mut archive, "EPUB/content.opf");
    let ncx = read_zip_text(&mut archive, "EPUB/toc.ncx");
    let front = read_zip_text(&mut archive, "EPUB/front.xhtml");
    let uri = meta.id.identifier_uri();
    assert!(opf.contains(&uri) && !opf.contains("dc:source") && !opf.contains("dc:publisher"));
    assert!(ncx.contains(&uri));
    assert!(front.contains("Local HTML") && front.contains("converted from local HTML"));
    assert!(!front.contains("arxiv2pb-local://"));
    assert!(front.contains("https://arxiv.org/abs/1706.03762#S1"));
}

#[test]
fn local_base_sentinel_handles_relative_protocol_relative_svg_and_forbidden_imgs() {
    let html = br#"<!DOCTYPE html>
<html>
<head><base href="http://169.254.169.254/latest/"></head>
<body>
  <article>
    <h1>Short Local Note</h1>
    <p>Paragraph with local and remote images.</p>
    <p><a href="other.html">rel</a> <a href="https://example.org/ref">ok</a> <a href="https://arxiv.org/abs/1706.03762#S1">arxiv</a></p>
    <img src="images/diagram.SVG?v=2#layer1" alt="diag"/>
    <img src="assets/photo.png" alt="photo"/>
    <img src="//cdn.example.org/plot.png" alt="proto"/>
    <img src="https://example.org/chart.png" alt="abs"/>
    <img src="/etc/passwd" alt="abs-path"/>
    <img src="file:///etc/passwd" alt="file"/>
    <img src="data:image/png;base64,AAAA" alt="data"/>
    <img src="javascript:alert(1)" alt="js"/>
  </article>
</body>
</html>"#;
    let meta = PaperMeta {
        id: DocumentId::local("field-note", LocalDocKind::Html, html),
        title: "Local Field Note".into(),
        authors: vec!["Grace Hopper".into()],
        abstract_text: "Compact summary.".into(),
        published: Some("2026-04-12".into()),
        primary_category: None,
    };
    let fetcher = RecordingFetcher::new([
        ("images/diagram.SVG?v=2#layer1", TINY_SVG.to_vec()),
        ("assets/photo.png", tiny_png()),
        ("https://cdn.example.org/plot.png", tiny_png()),
        ("https://example.org/chart.png", tiny_png()),
    ]);
    let mut out = Cursor::new(Vec::new());
    let stats = convert_html_to_epub_with_mode(
        &meta,
        HtmlSource::LocalHtml,
        LOCAL_BASE_SENTINEL,
        html,
        &fetcher,
        &ConvertOptions::default(),
        HtmlRootMode::ArticleOrBody,
        &mut out,
    )
    .expect("short local HTML should convert");

    assert_eq!(
        fetcher.taken_urls(),
        vec![
            "images/diagram.SVG?v=2#layer1",
            "assets/photo.png",
            "https://cdn.example.org/plot.png",
            "https://example.org/chart.png",
        ]
    );
    assert_eq!((stats.figures_embedded, stats.figures_failed), (4, 1));
    verify_local_epub_and_cover(&meta, out.into_inner());
}

#[test]
fn extract_html_meta_reads_head_tags_latexml_fallbacks_and_enforces_bounds() {
    let head_html = br#"<html><head>
      <title>Fallback Title</title>
      <meta name="citation_title" content="  Paper   Title  "/>
      <meta property="og:title" content="OG Title"/>
      <meta name="citation_author" content="Alice Smith"/>
      <meta name="author" content="alice smith"/>
      <meta name="DC.Creator" content="Bob Jones"/>
      <meta name="citation_publication_date" content="2025-11-03"/>
      <meta name="description" content="Short   abstract."/>
    </head><body><p>Body</p></body></html>"#;
    let extracted = extract_html_meta(head_html);
    assert_eq!(extracted.title.as_deref(), Some("Paper Title"));
    assert_eq!(extracted.authors, vec!["Alice Smith", "Bob Jones"]);
    assert_eq!(extracted.published.as_deref(), Some("2025-11-03"));
    assert_eq!(extracted.abstract_text.as_deref(), Some("Short abstract."));

    let latexml_html = br#"<html><head><title>Ignored</title></head><body>
      <article class="ltx_document">
        <h1 class="ltx_title ltx_title_document">LaTeXML Paper</h1>
        <span class="ltx_personname">Ada Lovelace</span>
        <span class="ltx_personname">ada lovelace</span>
        <div class="ltx_abstract">
          <h6 class="ltx_title ltx_title_abstract">Abstract</h6>
          <p>Real abstract body.</p>
        </div>
      </article>
    </body></html>"#;
    let ltx = extract_html_meta(latexml_html);
    assert_eq!(ltx.title.as_deref(), Some("LaTeXML Paper"));
    assert_eq!(ltx.authors, vec!["Ada Lovelace"]);
    assert_eq!(ltx.abstract_text.as_deref(), Some("Real abstract body."));

    let mut huge_head = String::from("<html><head>");
    let _ = write!(
        huge_head,
        r#"<meta name="citation_title" content="{}"/>"#,
        "T".repeat(900)
    );
    let _ = write!(
        huge_head,
        r#"<meta name="description" content="{}"/>"#,
        "A".repeat(10_000)
    );
    for i in 0..130 {
        let _ = write!(
            huge_head,
            r#"<meta name="author" content="Author{i} {}"/>"#,
            "X".repeat(250)
        );
    }
    huge_head.push_str("</head><body></body></html>");
    let bounded = extract_html_meta(huge_head.as_bytes());
    assert_eq!(bounded.title.unwrap().chars().count(), 512);
    assert_eq!(bounded.abstract_text.unwrap().chars().count(), 8_000);
    assert_eq!(bounded.authors.len(), 100);
    assert!(bounded.authors.iter().all(|a| a.chars().count() <= 200));

    let too_deep = format!("{}{}", "<div>".repeat(600), "</div>".repeat(600));
    assert_eq!(
        extract_html_meta(too_deep.as_bytes()),
        ExtractedMeta::default()
    );
}
