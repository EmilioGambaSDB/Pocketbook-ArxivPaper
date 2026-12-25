#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Real-process CLI integration tests (zero mocks, zero external network).

use std::fs;
use std::net::TcpListener;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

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
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_arxiv2pb"))
}

#[test]
fn cli_version_and_help_succeed() {
    let ver = Command::new(bin_path()).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    let expected = format!("arxiv2pb {}", env!("CARGO_PKG_VERSION"));
    assert!(stdout.contains(&expected), "unexpected --version: {stdout}");

    let help = Command::new(bin_path()).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("convert"));
    assert!(help_text.contains("send"));
    assert!(help_text.contains("zotero-sync"));

    let conv_help = Command::new(bin_path())
        .args(["convert", "--help"])
        .output()
        .unwrap();
    assert!(conv_help.status.success());
    let conv_text = String::from_utf8_lossy(&conv_help.stdout);
    for flag in [
        "--send",
        "--math-format",
        "--mathml",
        "--color-figures",
        "--eq-max-width",
        "--max-figure-width",
        "--no-pdf",
    ] {
        assert!(conv_text.contains(flag), "missing {flag} in convert --help");
    }

    let file_help = Command::new(bin_path())
        .args(["convert-file", "--help"])
        .output()
        .unwrap();
    assert!(file_help.status.success());
    let file_text = String::from_utf8_lossy(&file_help.stdout);
    assert!(
        file_text.contains("--online"),
        "missing --online in convert-file --help"
    );
}

#[test]
fn cli_config_and_flag_conflict_errors_exit_code_2() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_empty");

    let cases: &[&[&str]] = &[
        &["convert", "--send", "1706.03762"],
        &["convert", "--eq-max-width", "2.0", "1706.03762"],
        &["convert", " , ,  "],
        &["zotero-sync", "--check-only"],
        &["convert", "--mathml", "--math-format", "svg", "1706.03762"],
        &["zotero-sync", "--check-only", "--dry-run"],
        &["zotero-sync", "--dry-run", "--no-send"],
    ];
    for args in cases {
        let out = Command::new(bin_path())
            .current_dir(&tmp.0)
            .env_clear()
            .args(*args)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "expected exit 2 for {args:?}, stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

#[test]
fn cli_dotenv_hardening_and_process_env_precedence() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_dotenv");

    // UTF-8 BOM, export with tab, inline `#` comments, double-quote escapes, last-wins dupes.
    fs::write(
        tmp.0.join(".env"),
        "\u{feff}# comment\n\
         export\tSMTP_HOST=127.0.0.1 # inline comment\n\
         SMTP_PORT='not-a-port' # overwritten below\n\
         SMTP_PORT=587 # trailing comment\n\
         SMTP_USERNAME=reader@example.com\n\
         SMTP_PASSWORD=\"secret\\\"value\"\n\
         POCKETBOOK_EMAIL=device@pbsync.com\n",
    )
    .unwrap();

    // Parses cleanly (last-wins SMTP_PORT=587, BOM stripped, inline # stripped) and fails only on missing file.
    let ok_cfg = Command::new(bin_path())
        .current_dir(&tmp.0)
        .env_clear()
        .args(["send", "does-not-exist.epub"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&ok_cfg.stderr);
    assert_eq!(ok_cfg.status.code(), Some(1), "stderr was: {stderr}");
    assert!(
        stderr.contains("SMTP delivery failed") && stderr.contains("does-not-exist.epub"),
        "expected attachment error, got: {stderr}"
    );
    assert!(!stderr.contains("secret"));

    // SMTP_PORT=0 override in process env must be rejected with exit code 2.
    let port_zero = Command::new(bin_path())
        .current_dir(&tmp.0)
        .env_clear()
        .env("SMTP_PORT", "0")
        .args(["send", "does-not-exist.epub"])
        .output()
        .unwrap();
    assert_eq!(port_zero.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&port_zero.stderr).contains("Invalid SMTP_PORT"));

    // Symlinked .env must be refused with exit code 2.
    let sym_tmp = TempDir::new("arxiv2pb_cli_e2e_symenv");
    let target = sym_tmp.0.join("real.env");
    fs::write(&target, "SMTP_HOST=127.0.0.1\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&target, sym_tmp.0.join(".env")).unwrap();
        let sym_out = Command::new(bin_path())
            .current_dir(&sym_tmp.0)
            .env_clear()
            .args(["zotero-sync", "--check-only"])
            .output()
            .unwrap();
        assert_eq!(sym_out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&sym_out.stderr).contains("Refusing to load"));
    }
}

#[cfg(unix)]
#[test]
fn cli_send_rejects_symlink_before_tcp_connect() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_send_sym");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();

    let secret = tmp.0.join("secret.txt");
    let link = tmp.0.join("paper.epub");
    fs::write(&secret, b"top-secret-data").unwrap();
    std::os::unix::fs::symlink(&secret, &link).unwrap();

    let out = Command::new(bin_path())
        .current_dir(&tmp.0)
        .env_clear()
        .env("SMTP_HOST", "127.0.0.1")
        .env("SMTP_PORT", port.to_string())
        .env("SMTP_USERNAME", "sender@example.com")
        .env("SMTP_PASSWORD", "pw")
        .env("POCKETBOOK_EMAIL", "reader@pbsync.com")
        .args(["send", link.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("symlink"), "unexpected stderr: {stderr}");

    std::thread::sleep(Duration::from_millis(25));
    assert!(
        listener.accept().is_err(),
        "SMTP listener must receive zero connections when attachment is a symlink"
    );
}

fn corpus_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/2612.15470")
}

fn zip_entries(epub_path: &std::path::Path) -> Vec<String> {
    let out = Command::new("zipinfo")
        .args(["-1", epub_path.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "zipinfo failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

fn zip_read_text(epub_path: &std::path::Path, entry: &str) -> String {
    let out = Command::new("unzip")
        .args(["-p", epub_path.to_str().unwrap(), entry])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "unzip -p {entry} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn zip_read_chapters(epub_path: &std::path::Path, entries: &[String]) -> String {
    let mut all = String::new();
    for entry in entries {
        if entry.starts_with("EPUB/")
            && std::path::Path::new(entry)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("xhtml"))
            && entry != "EPUB/nav.xhtml"
            && entry != "EPUB/cover.xhtml"
        {
            all.push_str(&zip_read_text(epub_path, entry));
        }
    }
    all
}

fn copy_corpus_latexml_local(dest: &std::path::Path) -> PathBuf {
    let src = corpus_dir();
    let html_dst = dest.join("2612.15470.html");
    fs::copy(src.join("paper.html"), &html_dst).unwrap();
    let rel_root = dest.join("2612.15470v1");
    fs::create_dir_all(rel_root.join("figures")).unwrap();
    for entry in fs::read_dir(src.join("assets")).unwrap() {
        let path = entry.unwrap().path();
        let name = path.file_name().unwrap().to_str().unwrap();
        let (_, base) = name.split_once('_').unwrap();
        let target = if base == "logo.jpg" {
            rel_root.join("figures").join(base)
        } else {
            rel_root.join(base)
        };
        fs::copy(&path, target).unwrap();
    }
    html_dst
}

#[test]
fn cli_convert_file_latexml_offline_and_metadata_invariants() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_local_ltx");
    let in_dir = tmp.0.join("in");
    let out_dir = tmp.0.join("out");
    fs::create_dir_all(&in_dir).unwrap();
    let html_path = copy_corpus_latexml_local(&in_dir);

    let out = Command::new(bin_path())
        .current_dir(&in_dir)
        .env_clear()
        .args([
            "convert-file",
            "--offline",
            "-o",
            out_dir.to_str().unwrap(),
            html_path.file_name().unwrap().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "convert-file failed: {stderr}");
    let epub_path = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    assert!(epub_path.is_file(), "missing EPUB {}", epub_path.display());

    let entries = zip_entries(&epub_path);
    assert_eq!(entries.first().map(String::as_str), Some("mimetype"));
    assert_eq!(
        zip_read_text(&epub_path, "mimetype"),
        "application/epub+zip"
    );
    assert!(
        entries.iter().any(|e| e.starts_with("EPUB/images/fig_")),
        "expected embedded local figures in {entries:?}"
    );
    let opf = zip_read_text(&epub_path, "EPUB/content.opf");
    assert!(opf.contains("urn:arxiv2pb:local:html:"), "opf: {opf}");
    assert!(
        !opf.contains("<dc:publisher>arXiv</dc:publisher>"),
        "local EPUB must not claim arXiv publisher: {opf}"
    );
    let front = zip_read_text(&epub_path, "EPUB/front.xhtml");
    assert!(front.contains("Local HTML"), "expected Local HTML badge");
    let chapters = zip_read_chapters(&epub_path, &entries);
    // Remote arxiv-logo.svg (if inside article) must never fail offline conversion or embed a remote URL.
    assert!(
        !chapters.contains("https://static.arxiv.org"),
        "offline conversion must not leave remote image src in XHTML"
    );
}

fn run_cli(args: &[&str]) -> std::process::Output {
    Command::new(bin_path())
        .env_clear()
        .args(args)
        .output()
        .unwrap()
}

fn write_generic_article(in_dir: &std::path::Path) -> PathBuf {
    fs::create_dir_all(in_dir).unwrap();
    fs::copy(
        corpus_dir().join("assets/ad7ac753eaef2708_fig2.png"),
        in_dir.join("chart.png"),
    )
    .unwrap();
    let html_path = in_dir.join("note.html");
    fs::write(
        &html_path,
        "<!DOCTYPE html><html><head><title>Original Title</title></head>\
         <body><article><h1>Heading</h1><p>Real generic article body content for EPUB conversion.</p>\
         <figure><img src=\"chart.png\" alt=\"Chart\"/></figure></article></body></html>",
    )
    .unwrap();
    html_path
}

#[test]
fn cli_convert_file_generic_article_and_metadata_overrides() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_local_generic");
    let (in_dir, out_dir) = (tmp.0.join("in"), tmp.0.join("out"));
    let html_path = write_generic_article(&in_dir);
    let out = run_cli(&[
        "convert-file",
        "--offline",
        "--title",
        "Custom Reading Note",
        "--author",
        "Ada Lovelace",
        "--author",
        "Grace Hopper",
        "--published",
        "2025-05-01",
        "-o",
        out_dir.to_str().unwrap(),
        html_path.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let epub_path = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let figs = zip_entries(&epub_path)
        .into_iter()
        .filter(|e| e.starts_with("EPUB/images/fig_"))
        .count();
    assert_eq!(figs, 1);
    let opf = zip_read_text(&epub_path, "EPUB/content.opf");
    assert!(opf.contains("<dc:title>Custom Reading Note</dc:title>"));
    assert!(opf.contains("<dc:creator>Ada Lovelace</dc:creator>"));
    assert!(opf.contains("<dc:creator>Grace Hopper</dc:creator>"));
    assert!(opf.contains("<dc:date>2025-05-01</dc:date>"));
    assert!(opf.contains("urn:arxiv2pb:local:html:"));
    assert!(!opf.contains("<dc:publisher>"));
}

#[test]
fn cli_convert_file_strict_latexml_pdf_and_multi_override_errors() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_local_errs");
    let (in_dir, out_dir) = (tmp.0.join("in"), tmp.0.join("out"));
    let html_path = write_generic_article(&in_dir);
    let out_s = out_dir.to_str().unwrap();

    let strict = run_cli(&[
        "convert-file",
        "--strict-latexml",
        "--offline",
        "-o",
        out_s,
        html_path.to_str().unwrap(),
    ]);
    assert_eq!(strict.status.code(), Some(1));

    let pdf_bin = if cfg!(windows) {
        "arxiv2pb-pdf.exe"
    } else {
        "arxiv2pb-pdf"
    };
    let has_sibling_pdf = bin_path()
        .parent()
        .is_some_and(|dir| dir.join(pdf_bin).is_file());
    let (pdf_ext, pdf_magic) = (in_dir.join("paper.pdf"), in_dir.join("disguised.html"));
    fs::write(&pdf_ext, b"%PDF-1.7\n").unwrap();
    fs::write(&pdf_magic, b"%PDF-1.4\n").unwrap();
    for bad in [&pdf_ext, &pdf_magic] {
        let res = run_cli(&[
            "convert-file",
            "--offline",
            "-o",
            out_s,
            bad.to_str().unwrap(),
        ]);
        let err = String::from_utf8_lossy(&res.stderr);
        assert_eq!(res.status.code(), Some(1), "stderr: {err}");
        if has_sibling_pdf {
            assert!(
                err.contains("arxiv2pb-pdf") && err.contains("failed"),
                "stderr: {err}"
            );
        } else {
            assert!(
                err.contains("arxiv2pb-pdf") && err.contains("docker build --target pdf"),
                "stderr: {err}"
            );
        }
    }

    assert_multi_override_rejected(&html_path, &in_dir, out_s);
}

fn assert_multi_override_rejected(
    html_path: &std::path::Path,
    in_dir: &std::path::Path,
    out_s: &str,
) {
    let second = in_dir.join("note2.html");
    fs::copy(html_path, &second).unwrap();
    for flag in ["--title", "--author", "--published"] {
        let multi = run_cli(&[
            "convert-file",
            "--offline",
            flag,
            "val",
            "-o",
            out_s,
            html_path.to_str().unwrap(),
            second.to_str().unwrap(),
        ]);
        assert_eq!(multi.status.code(), Some(2), "expected exit 2 for {flag}");
    }
}

#[cfg(unix)]
const ADV_HTML: &str = "<!DOCTYPE html><html><head><title>Security Check</title></head>\
    <body><article><p>Testing local figure confinement with multiple adversarial refs.</p>\
    <img src=\"ok.png\" alt=\"Allowed\"/>\
    <img src=\"escape.png\" alt=\"Symlink\"/>\
    <img src=\"../outside/secret.png\" alt=\"Traversal\"/>\
    <img src=\"sub/%2e%2e/%2e%2e/outside/secret.png\" alt=\"EncodedTraversal\"/>\
    <img src=\"/etc/passwd\" alt=\"Abs\"/>\
    <img src=\"file:///etc/passwd\" alt=\"FileUri\"/>\
    <img src=\"data:image/png;base64,iVBORw0KGgo=\" alt=\"DataUri\"/>\
    <img src=\"https://example.com/remote.png\" alt=\"Remote\"/>\
    </article></body></html>";

#[cfg(unix)]
#[test]
fn cli_convert_file_blocks_symlinks_traversal_and_remote_offline() {
    let tmp = TempDir::new("arxiv2pb_cli_e2e_local_adv");
    let (in_dir, outside, out_dir) = (tmp.0.join("in"), tmp.0.join("outside"), tmp.0.join("out"));
    fs::create_dir_all(&in_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();
    let assets = corpus_dir().join("assets");
    fs::copy(
        assets.join("e4c2a8aa893ea72e_fig1.png"),
        in_dir.join("ok.png"),
    )
    .unwrap();
    fs::copy(
        assets.join("ad7ac753eaef2708_fig2.png"),
        outside.join("secret.png"),
    )
    .unwrap();
    std::os::unix::fs::symlink(outside.join("secret.png"), in_dir.join("escape.png")).unwrap();

    let (real_html, link_html) = (in_dir.join("page.html"), in_dir.join("link.html"));
    fs::write(&real_html, ADV_HTML).unwrap();
    std::os::unix::fs::symlink(&real_html, &link_html).unwrap();

    let out_s = out_dir.to_str().unwrap();
    let sym_in = run_cli(&[
        "convert-file",
        "--offline",
        "-o",
        out_s,
        link_html.to_str().unwrap(),
    ]);
    assert_eq!(sym_in.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&sym_in.stderr).contains("symlink"));

    let out = run_cli(&[
        "convert-file",
        "--offline",
        "-o",
        out_s,
        real_html.to_str().unwrap(),
    ]);
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let epub_path = PathBuf::from(String::from_utf8(out.stdout).unwrap().trim());
    let entries = zip_entries(&epub_path);
    let fig_count = entries
        .iter()
        .filter(|e| e.starts_with("EPUB/images/fig_"))
        .count();
    assert_eq!(fig_count, 1, "expected only ok.png in {entries:?}");
    let chapters = zip_read_chapters(&epub_path, &entries);
    assert!(chapters.contains("[external figure blocked]"));
    assert!(chapters.contains("[figure unavailable]"));
}
