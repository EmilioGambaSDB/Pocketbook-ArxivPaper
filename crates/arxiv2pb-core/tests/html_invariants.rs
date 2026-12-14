#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::HashSet;

use arxiv2pb_core::dom::parse_html;
use arxiv2pb_core::passes::{ChapterXhtml, extract_and_sanitize, transform_and_serialize};
use arxiv2pb_core::{ArxivId, HtmlSource, PaperMeta};
use proptest::prelude::*;

const FORBIDDEN_TAGS: &[&str] = &[
    "script", "style", "iframe", "form", "input", "button", "video", "audio", "dialog", "textarea",
    "noscript", "object", "embed",
];

const BLOCK_TAGS: &[&str] = &[
    "address",
    "article",
    "aside",
    "blockquote",
    "dd",
    "details",
    "div",
    "dl",
    "dt",
    "figcaption",
    "figure",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "hr",
    "li",
    "ol",
    "p",
    "pre",
    "section",
    "table",
    "ul",
];

const INLINE_ONLY_CONTAINERS: &[&str] = &[
    "p", "a", "h1", "h2", "h3", "h4", "h5", "h6", "span", "em", "strong", "caption",
];

fn sample_meta() -> PaperMeta {
    PaperMeta {
        arxiv_id: ArxivId::parse("1706.03762v7").unwrap(),
        title: "Attention Is All You Need".into(),
        authors: vec!["Ashish Vaswani".into()],
        abstract_text: "Abstract.".into(),
        published: Some("2017-06-12".into()),
        primary_category: Some("cs.CL".into()),
    }
}

fn assert_xhtml_invariants(chapters: &[ChapterXhtml]) {
    assert!(!chapters.is_empty(), "expected at least one chapter");
    let mut global_ids = HashSet::new();

    for ch in chapters {
        let doc = roxmltree::Document::parse_with_options(
            &ch.xhtml,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..roxmltree::ParsingOptions::default()
            },
        )
        .unwrap_or_else(|e| {
            panic!("invalid XML in {}: {e}\n{}", ch.file_name, ch.xhtml);
        });

        for node in doc.descendants().filter(roxmltree::Node::is_element) {
            let tag = node.tag_name().name();
            let lower = tag.to_ascii_lowercase();

            assert!(
                !FORBIDDEN_TAGS.contains(&lower.as_str()),
                "forbidden tag <{tag}> survived in {}",
                ch.file_name
            );

            for attr in node.attributes() {
                let name_lower = attr.name().to_ascii_lowercase();
                assert!(
                    !name_lower.starts_with("on"),
                    "event handler attr {} survived on <{tag}>",
                    attr.name()
                );
                assert!(
                    name_lower != "style",
                    "untrusted style attr survived on <{tag}>: {:?}",
                    attr.value()
                );
                if name_lower == "href" || name_lower == "src" {
                    let v = attr.value().trim().to_ascii_lowercase();
                    assert!(
                        !v.starts_with("javascript:")
                            && !v.starts_with("data:")
                            && !v.starts_with("vbscript:")
                            && !v.starts_with("mailto:"),
                        "forbidden URI scheme survived in {name_lower}={v:?}"
                    );
                }
                if name_lower == "id" {
                    assert!(!attr.value().is_empty(), "empty id survived");
                    assert!(
                        !attr.value().chars().any(char::is_whitespace),
                        "whitespace id survived: {:?}",
                        attr.value()
                    );
                    assert!(
                        global_ids.insert(attr.value().to_owned()),
                        "duplicate id {:?} found in {}",
                        attr.value(),
                        ch.file_name
                    );
                }
            }

            if BLOCK_TAGS.contains(&lower.as_str()) {
                for anc in node.ancestors().skip(1).filter(roxmltree::Node::is_element) {
                    let anc_lower = anc.tag_name().name().to_ascii_lowercase();
                    assert!(
                        !INLINE_ONLY_CONTAINERS.contains(&anc_lower.as_str()),
                        "block tag <{tag}> nested inside inline/phrasing <{anc_lower}> in {}\n{}",
                        ch.file_name,
                        ch.xhtml
                    );
                }
            }

            if lower == "a" {
                for anc in node.ancestors().skip(1).filter(roxmltree::Node::is_element) {
                    assert!(
                        !anc.tag_name().name().eq_ignore_ascii_case("a"),
                        "nested <a> inside <a> in {}",
                        ch.file_name
                    );
                }
            }
        }
    }
}

#[test]
fn sanitizes_xss_spoofed_hosts_duplicate_ids_and_block_in_inline() {
    let html = r##"<!DOCTYPE html>
<html>
<head>
  <base href="http://169.254.169.254/latest/meta-data/">
  <script>alert('head')</script>
  <style>body { color: red; }</style>
</head>
<body>
  <article class="ltx_document">
    <div class="ltx_page_header"><nav>nav chrome</nav></div>
    <span class="ltx_role_email"><a href="mailto:author@example.com">author@example.com</a></span>
    <span class="ltx_ERROR">\unknownmacro</span>
    <script>alert(1)</script>
    <iframe src="https://evil.example/frame"></iframe>
    <form action="https://evil.example"><input type="text"><button>Go</button></form>
    <video src="v.mp4"></video><audio src="a.mp3"></audio>
    <p onclick="evil()" style="color:red">
      Intro <a href="javascript:alert(1)">badjs</a>
      <a href="data:text/html,<script>1</script>">baddata</a>
      <a href="vbscript:msgbox(1)">badvb</a>
      <a href="https://evil-arxiv.org.attacker.com/abs/1706.03762#S1">spoof</a>
      <a href="https://arxiv.org/abs/1706.03762#S1">legit</a>
      <a href="https://example.com/a b">with space</a>
    </p>
    <p>before<table><caption><p>Table cap</p></caption><tr><td style="background:url(http://evil)">cell</td></tr></table>after</p>
    <a href="#S1"><div>nested block in link</div></a>
    <object data="1706.03762v7/fig1.svg" width="400"></object>
    <section id="S1">
      <h2 id="S1">1 Introduction <div class="sub">Subtitle</div></h2>
      <p id="S1">Paragraph with footnote<span class="ltx_note ltx_role_footnote"><span class="ltx_note_mark">1</span><span class="ltx_note_content"><p>Footnote para</p></span></span>.</p>
      <table class="ltx_equation" id="S1.E1">
        <tr id="S1.Ex1"><td class="ltx_eqn_cell">x = y</td><td class="ltx_eqn_eqno">(1)</td></tr>
      </table>
    </section>
  </article>
</body>
</html>"##;

    let meta = sample_meta();
    let mut arena = parse_html(html.as_bytes());
    let (article, effective_base) =
        extract_and_sanitize(&mut arena, "https://arxiv.org/html/1706.03762v7", &meta).unwrap();

    // Malicious cross-origin <base href> MUST be ignored.
    assert_eq!(effective_base, "https://arxiv.org/html/1706.03762v7");

    let chapters = transform_and_serialize(&mut arena, article, &meta, HtmlSource::ArxivHtml);
    assert_xhtml_invariants(&chapters);

    let all_xhtml: String = chapters.iter().map(|c| c.xhtml.as_str()).collect();
    // Review Focus #2: spoofed host must NOT be rewritten to local #S1!
    assert!(
        all_xhtml.contains("https://evil-arxiv.org.attacker.com/abs/1706.03762#S1"),
        "spoofed host link should remain external, not rewritten to local anchor:\n{all_xhtml}"
    );
    // Legit same-paper anchor SHOULD be rewritten to ch01.xhtml#S1!
    assert!(
        all_xhtml.contains("href=\"ch01.xhtml#S1\""),
        "legit same-paper cross-chapter link should point to ch01.xhtml#S1:\n{all_xhtml}"
    );
    // Space in href must be percent-encoded.
    assert!(
        all_xhtml.contains("https://example.com/a%20b"),
        "spaces in href should be percent-encoded:\n{all_xhtml}"
    );
    // Author email removed, .ltx_ERROR unwrapped, <object> converted to <img>, equation table flattened.
    assert!(!all_xhtml.contains("author@example.com"));
    assert!(all_xhtml.contains("\\unknownmacro"));
    assert!(!all_xhtml.contains("ltx_ERROR"));
    assert!(all_xhtml.contains("fig1.svg"));
    assert!(all_xhtml.contains("class=\"equation\""));
    assert!(all_xhtml.contains("class=\"eqno\""));
    assert!(all_xhtml.contains("epub:type=\"noteref\""));
    assert!(all_xhtml.contains("epub:type=\"footnote\""));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    #[test]
    fn arbitrary_malicious_html_fragments_always_satisfy_xhtml_invariants(
        snippets in prop::collection::vec(
            prop_oneof![
                Just("<script>alert(1)</script>".to_owned()),
                Just("<style>p{color:red}</style>".to_owned()),
                Just("<iframe src=\"http://169.254.169.254/\"></iframe>".to_owned()),
                Just("<form><input value=\"x\"><button>b</button></form>".to_owned()),
                Just("<video src=\"x\"></video><audio src=\"y\"></audio>".to_owned()),
                Just("<p onclick=\"x()\" style=\"background:url(http://e)\">text</p>".to_owned()),
                Just("<a href=\"javascript:alert(1)\">js</a>".to_owned()),
                Just("<a href=\"data:text/html,hi\">data</a>".to_owned()),
                Just("<a href=\"vbscript:run\">vb</a>".to_owned()),
                Just("<a href=\"https://evil-arxiv.org.attacker.com/abs/1706.03762#S1\">spoof</a>".to_owned()),
                Just("<div id=\"S1\">dup1</div><span id=\"S1\">dup2</span>".to_owned()),
                Just("<a href=\"#S1\"><div>block in a</div></a>".to_owned()),
                Just("<p>a<table><caption><p>c</p></caption><tr><td style=\"width:100%\">d</td></tr></table>b</p>".to_owned()),
                Just("<h3>Head <div>blk</div></h3>".to_owned()),
                Just("<span><em><strong><ul><li>item</li></ul></strong></em></span>".to_owned()),
                Just("<section id=\"S1\"><h2>Sec</h2><p>Body text</p></section>".to_owned()),
                "\\PC{0,40}".prop_map(|s| format!("<p>{s}</p>")),
            ],
            1..12
        )
    ) {
        let body = snippets.join("\n");
        let doc = format!(
            "<!DOCTYPE html><html><body><article class=\"ltx_document\">{body}</article></body></html>"
        );
        let meta = sample_meta();
        let mut arena = parse_html(doc.as_bytes());
        let (article, _) =
            extract_and_sanitize(&mut arena, "https://arxiv.org/html/1706.03762v7", &meta).unwrap();
        let chapters = transform_and_serialize(&mut arena, article, &meta, HtmlSource::ArxivHtml);
        assert_xhtml_invariants(&chapters);
    }
}

#[test]
fn real_cc_by_corpus_papers_satisfy_all_xhtml_invariants() {
    let manifest_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let corpus_dir = manifest_dir.join("../../tests/corpus");
    for paper_id in ["2312.00752", "2612.15457", "2612.15470"] {
        let html_path = corpus_dir.join(paper_id).join("paper.html");
        let bytes = std::fs::read(&html_path).expect("corpus paper.html should exist");
        let meta = PaperMeta {
            arxiv_id: ArxivId::parse(paper_id).unwrap(),
            title: format!("Corpus {paper_id}"),
            authors: vec!["Author".into()],
            abstract_text: String::new(),
            published: Some("2024-01-01".into()),
            primary_category: Some("cs.LG".into()),
        };
        let mut arena = parse_html(&bytes);
        let (article, _) = extract_and_sanitize(
            &mut arena,
            &format!("https://arxiv.org/html/{paper_id}"),
            &meta,
        )
        .unwrap();
        assert!(
            arena.text_char_count(article) >= 1500,
            "paper {paper_id} should have >= 1500 chars of extracted text"
        );
        let chapters = transform_and_serialize(&mut arena, article, &meta, HtmlSource::ArxivHtml);
        assert!(
            chapters.len() >= 3,
            "paper {paper_id} should split into multiple chapters, got {}",
            chapters.len()
        );
        assert_xhtml_invariants(&chapters);
    }
}
