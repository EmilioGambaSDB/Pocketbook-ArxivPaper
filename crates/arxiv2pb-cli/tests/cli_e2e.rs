#![forbid(unsafe_code)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Real-process CLI integration tests (zero mocks, zero external network).

use std::fs;
use std::path::PathBuf;
use std::process::Command;

fn bin_path() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_arxiv2pb"))
}

#[test]
fn cli_version_and_help_succeed() {
    let ver = Command::new(bin_path()).arg("--version").output().unwrap();
    assert!(ver.status.success());
    let stdout = String::from_utf8_lossy(&ver.stdout);
    assert!(
        stdout.contains("arxiv2pb 0.2.0"),
        "unexpected --version: {stdout}"
    );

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
fn cli_config_and_option_errors_exit_code_2() {
    let tmp = std::env::temp_dir().join("arxiv2pb_cli_e2e_empty");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    // Missing SMTP_HOST when --send is set -> exit code 2 without hitting network.
    let out = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .args(["convert", "--send", "1706.03762"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("Missing setting SMTP_HOST"),
        "expected missing SMTP_HOST error, got: {stderr}"
    );

    // Invalid option bounds -> exit code 2.
    let bad_width = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .args(["convert", "--eq-max-width", "2.0", "1706.03762"])
        .output()
        .unwrap();
    assert_eq!(bad_width.status.code(), Some(2));

    // Whitespace/comma-only paper input -> exit code 2.
    let empty_refs = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .args(["convert", " , ,  "])
        .output()
        .unwrap();
    assert_eq!(empty_refs.status.code(), Some(2));

    // Missing ZOTERO_API_KEY -> exit code 2.
    let missing_zotero = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .args(["zotero-sync", "--check-only"])
        .output()
        .unwrap();
    assert_eq!(missing_zotero.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&missing_zotero.stderr).contains("ZOTERO_API_KEY"));

    let _ = fs::remove_dir_all(&tmp);
}

#[test]
fn cli_dotenv_loads_and_process_env_takes_precedence() {
    let tmp = std::env::temp_dir().join("arxiv2pb_cli_e2e_dotenv");
    let _ = fs::remove_dir_all(&tmp);
    fs::create_dir_all(&tmp).unwrap();

    fs::write(
        tmp.join(".env"),
        "# comment\n\
         export SMTP_HOST=\"smtp.example.com\"\n\
         SMTP_PORT='not-a-port'\n\
         SMTP_USERNAME=reader@example.com\n\
         SMTP_PASSWORD=secret-value\n\
         POCKETBOOK_EMAIL=device@pbsync.com\n",
    )
    .unwrap();

    // 1. Without overriding SMTP_PORT in process env, .env is read and invalid port yields exit 2.
    let from_dotenv = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .args(["send", "does-not-exist.epub"])
        .output()
        .unwrap();
    assert_eq!(from_dotenv.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&from_dotenv.stderr);
    assert!(
        stderr.contains("Invalid SMTP_PORT"),
        "expected .env SMTP_PORT parse failure, got: {stderr}"
    );

    // 2. Setting SMTP_PORT=587 in process env overrides .env; config succeeds and send fails on
    //    non-existent local file (exit code 1, zero network calls).
    let env_wins = Command::new(bin_path())
        .current_dir(&tmp)
        .env_clear()
        .env("SMTP_PORT", "587")
        .args(["send", "does-not-exist.epub"])
        .output()
        .unwrap();
    assert_eq!(
        env_wins.status.code(),
        Some(1),
        "stderr was: {}",
        String::from_utf8_lossy(&env_wins.stderr)
    );
    let stderr2 = String::from_utf8_lossy(&env_wins.stderr);
    assert!(
        stderr2.contains("SMTP delivery failed") && stderr2.contains("does-not-exist.epub"),
        "expected attachment error after env override, got: {stderr2}"
    );

    let _ = fs::remove_dir_all(&tmp);
}
