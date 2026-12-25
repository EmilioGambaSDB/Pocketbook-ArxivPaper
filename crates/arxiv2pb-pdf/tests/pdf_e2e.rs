#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Real-process E2E tests for `arxiv2pb-pdf` using minimal valid PDF 1.4 byte fixtures.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

use zip::ZipArchive;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("{prefix}_{}_{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_arxiv2pb-pdf"))
}

fn build_pdf(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::from(&b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n"[..]);
    let mut offsets = vec![0usize];
    for (idx, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", idx + 1).as_bytes());
        out.extend_from_slice(body);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref_offset = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n", objects.len() + 1).as_bytes());
    out.extend_from_slice(b"0000000000 65535 f \n");
    for &off in &offsets[1..] {
        out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref_offset}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    out
}

fn pdf_stream(dict_entries: &str, data: &[u8]) -> Vec<u8> {
    let mut buf = format!("<< {dict_entries} /Length {} >>\nstream\n", data.len()).into_bytes();
    buf.extend_from_slice(data);
    buf.extend_from_slice(b"\nendstream");
    buf
}

fn rich_sample_pdf() -> Vec<u8> {
    // Coordinates are in PDF points (origin bottom-left, 612x792 Letter page).
    let content = [
        // Large bold heading
        "BT /F2 20 Tf 72 740 Td (Sample Research Paper) Tj ET",
        // Intro prose with bold, italic, superscript, subscript using PDF text rise (Ts)
        "BT /F1 11 Tf 72 700 Td (This document tests ) Tj /F2 11 Tf (bold text) Tj /F1 11 Tf ( and ) Tj /F3 11 Tf (italic text) Tj /F1 11 Tf ( together with x) Tj 4 Ts /F1 7 Tf (2) Tj 0 Ts /F1 11 Tf ( and H) Tj -3 Ts /F1 7 Tf (2) Tj 0 Ts /F1 11 Tf (O formulas in body copy.) Tj ET",
        // Second paragraph with generous prose so visible_chars >> 100
        "BT /F1 11 Tf 72 676 Td (Additional context ensures robust extraction across headings, paragraphs, inline styles, lists, and hyperlink annotations.) Tj ET",
        // Bullet list items
        "BT /F1 11 Tf 84 644 Td (- First bullet item with enough text to read cleanly) Tj ET",
        "BT /F1 11 Tf 84 628 Td (- Second bullet item continuing the unordered list) Tj ET",
        // Hyperlink text lines matching /Annots rectangles below
        "BT /F1 11 Tf 72 596 Td (Safe Link) Tj ET",
        "BT /F1 11 Tf 72 572 Td (Unsafe Link) Tj ET",
    ]
    .join("\n");

    let objects = vec![
        // 1: Catalog
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        // 2: Pages
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        // 3: Page
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 4 0 R /F2 5 0 R /F3 6 0 R >> >> /Contents 7 0 R /Annots [8 0 R 9 0 R] >>".to_vec(),
        // 4-6: Standard Type1 fonts
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold >>".to_vec(),
        b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Oblique >>".to_vec(),
        // 7: Content stream
        pdf_stream("", content.as_bytes()),
        // 8: Allowed HTTPS link annotation
        b"<< /Type /Annot /Subtype /Link /Rect [70 592 140 610] /Border [0 0 0] /A << /S /URI /URI (https://example.org/paper) >> >>".to_vec(),
        // 9: Forbidden javascript: link annotation
        b"<< /Type /Annot /Subtype /Link /Rect [70 568 160 586] /Border [0 0 0] /A << /S /URI /URI (javascript:alert\\(1\\)) >> >>".to_vec(),
    ];
    build_pdf(&objects)
}

fn scanned_image_only_pdf() -> Vec<u8> {
    // 80x80 solid gray image (DeviceGray, 8 bpc = 6400 bytes), painted full-page with no text ops.
    let pixels = vec![0xD0u8; 80 * 80];
    let content = b"q 612 0 0 792 0 0 cm /Im0 Do Q";
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /XObject << /Im0 4 0 R >> >> /Contents 5 0 R >>".to_vec(),
        pdf_stream(
            "/Type /XObject /Subtype /Image /Width 80 /Height 80 /ColorSpace /DeviceGray /BitsPerComponent 8",
            &pixels,
        ),
        pdf_stream("", content),
    ];
    build_pdf(&objects)
}

fn read_epub_text_entries(path: &Path) -> String {
    let file = File::open(path).unwrap();
    let mut zip = ZipArchive::new(file).unwrap();
    let mut all = String::new();
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).unwrap();
        let name = entry.name().unwrap().into_owned();
        let ext = Path::new(&name).extension();
        if name == "mimetype"
            || ext.is_some_and(|e| {
                e.eq_ignore_ascii_case("xhtml")
                    || e.eq_ignore_ascii_case("opf")
                    || e.eq_ignore_ascii_case("ncx")
            })
        {
            let mut s = String::new();
            entry.read_to_string(&mut s).unwrap();
            all.push_str("\n--- ");
            all.push_str(&name);
            all.push_str(" ---\n");
            all.push_str(&s);
        }
    }
    all
}

#[test]
fn converts_rich_pdf_to_semantic_epub_and_blocks_javascript_links() {
    let dir = TempDir::new("arxiv2pb_pdf_rich");
    let input = dir.path().join("sample.pdf");
    let out_dir = dir.path().join("out");
    fs::write(&input, rich_sample_pdf()).unwrap();

    let output = Command::new(bin_path())
        .args(["-o"])
        .arg(&out_dir)
        .arg(&input)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let epub_path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    assert!(
        epub_path.is_file(),
        "missing output {}",
        epub_path.display()
    );

    let combined = read_epub_text_entries(&epub_path);
    assert!(combined.contains("application/epub+zip"));
    assert!(combined.contains("Local PDF"));
    assert!(combined.contains("urn:arxiv2pb:local:pdf:"));
    assert!(
        combined.contains("<strong>bold text</strong>"),
        "combined={combined}"
    );
    assert!(
        combined.contains("<em>italic text</em>"),
        "combined={combined}"
    );
    assert!(combined.contains("<sup>2</sup>"), "combined={combined}");
    assert!(combined.contains("<sub>2</sub>"), "combined={combined}");
    assert!(combined.contains("<li>"), "combined={combined}");
    assert!(
        combined.contains("href=\"https://example.org/paper\""),
        "combined={combined}"
    );
    assert!(
        !combined.to_ascii_lowercase().contains("javascript:"),
        "javascript link leaked into EPUB: {combined}"
    );
}

#[test]
fn rejects_scanned_image_only_pdf_with_ocr_message() {
    let dir = TempDir::new("arxiv2pb_pdf_scan");
    let input = dir.path().join("scan.pdf");
    let out_dir = dir.path().join("out");
    fs::write(&input, scanned_image_only_pdf()).unwrap();

    let output = Command::new(bin_path())
        .args(["-o"])
        .arg(&out_dir)
        .arg(&input)
        .output()
        .unwrap();
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    assert!(stderr.contains("scanned"), "stderr={stderr}");
    assert!(stderr.contains("ocr"), "stderr={stderr}");
}

#[cfg(unix)]
#[test]
fn refuses_symlinked_input_pdf_with_exit_1() {
    let dir = TempDir::new("arxiv2pb_pdf_symlink");
    let real = dir.path().join("real.pdf");
    let link = dir.path().join("link.pdf");
    let out_dir = dir.path().join("out");
    fs::write(&real, rich_sample_pdf()).unwrap();
    std::os::unix::fs::symlink(&real, &link).unwrap();

    let output = Command::new(bin_path())
        .args(["-o"])
        .arg(&out_dir)
        .arg(&link)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(1),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr).to_ascii_lowercase();
    assert!(stderr.contains("symlink"), "stderr={stderr}");
}

#[test]
fn rejects_title_override_with_multiple_files_exit_2() {
    let dir = TempDir::new("arxiv2pb_pdf_multi");
    let a = dir.path().join("a.pdf");
    let b = dir.path().join("b.pdf");
    let out_dir = dir.path().join("out");
    fs::write(&a, rich_sample_pdf()).unwrap();
    fs::write(&b, rich_sample_pdf()).unwrap();

    let output = Command::new(bin_path())
        .args(["--title", "Override", "-o"])
        .arg(&out_dir)
        .arg(&a)
        .arg(&b)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(2),
        "stderr={}",
        String::from_utf8_lossy(&output.stderr)
    );
}
