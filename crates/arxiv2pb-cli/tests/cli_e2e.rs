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
