//! Send-to-PocketBook SMTP delivery via `lettre` + `rustls` (`ring`).
//! Enforces SMTPS (port 465) or required STARTTLS (never plaintext downgrade),
//! `SecretString` passwords, `is_file()` checks, and the 20 MiB attachment cap.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use arxiv2pb_core::Limits;
use lettre::message::header::ContentType;
use lettre::message::{Attachment, Mailbox, MultiPart, SinglePart};
use lettre::transport::smtp::authentication::Credentials;
use lettre::{Message, SmtpTransport, Transport};
use secrecy::{ExposeSecret, SecretString};
use tracing::info;

use crate::policy::NetError;

/// SMTP credentials and delivery configuration (`password` is redacted in `Debug` output).
#[derive(Debug, Clone)]
pub struct SmtpConfig {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub password: SecretString,
    pub sender: String,
    pub recipient: String,
}

/// Sends each file as its own e-mail over TLS-enforced SMTP (SMTPS on 465, Required STARTTLS otherwise).
pub fn send_files(paths: &[PathBuf], cfg: &SmtpConfig) -> Result<(), NetError> {
    validate_attachments(paths)?;

    let builder = if cfg.port == 465 {
        SmtpTransport::relay(&cfg.host).map_err(|e| NetError::Mail(e.to_string()))?
    } else {
        SmtpTransport::starttls_relay(&cfg.host).map_err(|e| NetError::Mail(e.to_string()))?
    };

    let mailer = builder
        .port(cfg.port)
        .credentials(Credentials::new(
            cfg.username.clone(),
            cfg.password.expose_secret().to_owned(),
        ))
        .timeout(Some(Duration::from_secs(60)))
        .build();

    send_via_transport(&mailer, paths, cfg)
}

/// Loopback plaintext transport strictly gated behind `test-loopback` for real TCP SMTP framing tests.
#[cfg(feature = "test-loopback")]
pub fn send_files_loopback_plaintext_for_test(
    paths: &[PathBuf],
    cfg: &SmtpConfig,
) -> Result<(), NetError> {
    validate_attachments(paths)?;
    let mailer = SmtpTransport::builder_dangerous("127.0.0.1")
        .port(cfg.port)
        .timeout(Some(Duration::from_secs(15)))
        .build();
    send_via_transport(&mailer, paths, cfg)
}

fn check_non_symlink_regular(path: &Path) -> Result<fs::Metadata, NetError> {
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| NetError::InvalidAttachment(format!("{}: {e}", path.display())))?;
    if lmeta.file_type().is_symlink() {
        return Err(NetError::InvalidAttachment(format!(
            "{} is a symlink (rejected)",
            path.display()
        )));
    }
    if !lmeta.is_file() {
        return Err(NetError::InvalidAttachment(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    Ok(lmeta)
}

fn check_size(path: &Path, len: u64) -> Result<(), NetError> {
    if len > Limits::MAX_SMTP_ATTACHMENT_BYTES as u64 {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("attachment")
            .to_owned();
        return Err(NetError::AttachmentTooLarge {
            name,
            actual: len,
            limit: Limits::MAX_SMTP_ATTACHMENT_BYTES,
        });
    }
    Ok(())
}

fn validate_attachments(paths: &[PathBuf]) -> Result<(), NetError> {
    for path in paths {
        let meta = check_non_symlink_regular(path)?;
        check_size(path, meta.len())?;
    }
    Ok(())
}

fn read_attachment_bounded(path: &Path) -> Result<Vec<u8>, NetError> {
    use std::io::Read as _;
    let lmeta = check_non_symlink_regular(path)?;
    check_size(path, lmeta.len())?;
    let mut file = fs::File::open(path)?;
    let fmeta = file.metadata()?;
    if !fmeta.is_file() {
        return Err(NetError::InvalidAttachment(format!(
            "{} is not a regular file",
            path.display()
        )));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != fmeta.dev() || lmeta.ino() != fmeta.ino() {
            return Err(NetError::InvalidAttachment(format!(
                "{} changed during open (TOCTOU rejected)",
                path.display()
            )));
        }
    }
    check_size(path, fmeta.len())?;
    let mut out = Vec::with_capacity((fmeta.len() as usize).min(Limits::MAX_SMTP_ATTACHMENT_BYTES));
    let mut buf = [0u8; 16 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        check_size(path, out.len().saturating_add(n) as u64)?;
        out.extend_from_slice(&buf[..n]);
    }
    Ok(out)
}

fn send_via_transport(
    mailer: &SmtpTransport,
    paths: &[PathBuf],
    cfg: &SmtpConfig,
) -> Result<(), NetError> {
    let from: Mailbox = cfg
        .sender
        .parse()
        .map_err(|e| NetError::Mail(format!("invalid sender {:?}: {e}", cfg.sender)))?;
    let to: Mailbox = cfg
        .recipient
        .parse()
        .map_err(|e| NetError::Mail(format!("invalid recipient {:?}: {e}", cfg.recipient)))?;

    for path in paths {
        let msg = build_message(&from, &to, path)?;
        mailer
            .send(&msg)
            .map_err(|e| NetError::Mail(format!("SMTP send failed for {}: {e}", path.display())))?;
        info!(file = %path.display(), recipient = %cfg.recipient, "sent paper to PocketBook");
    }
    Ok(())
}

fn build_message(from: &Mailbox, to: &Mailbox, path: &Path) -> Result<Message, NetError> {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| {
            NetError::InvalidAttachment(format!("invalid filename: {}", path.display()))
        })?
        .to_owned();
    let subject = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(&filename)
        .to_owned();
    let bytes = read_attachment_bounded(path)?;

    let mime_str = match path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .as_deref()
    {
        Some("epub") => "application/epub+zip",
        Some("pdf") => "application/pdf",
        _ => "application/octet-stream",
    };
    let content_type = ContentType::parse(mime_str)
        .map_err(|e| NetError::Mail(format!("invalid content-type {mime_str}: {e}")))?;

    let attachment = Attachment::new(filename.clone()).body(bytes, content_type);
    let body = MultiPart::mixed()
        .singlepart(SinglePart::plain(format!(
            "{filename}\n\nSent by arxiv2pb."
        )))
        .singlepart(attachment);

    Message::builder()
        .from(from.clone())
        .to(to.clone())
        .subject(subject)
        .multipart(body)
        .map_err(|e| NetError::Mail(e.to_string()))
}
