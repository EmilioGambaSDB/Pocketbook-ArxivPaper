//! Symlink-safe atomic file output, collision disambiguation, and failure classification.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use arxiv2pb_core::{DocumentId, PaperMeta, SafeFilename};
use arxiv2pb_net::NetError;

use crate::envfile::ConfigError;

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum FailKind {
    Permanent,
    Transient,
}

#[derive(Debug)]
pub(crate) struct PaperError {
    pub(crate) kind: FailKind,
    pub(crate) message: String,
}

impl PaperError {
    pub(crate) fn transient(message: String) -> Self {
        Self {
            kind: FailKind::Transient,
            message,
        }
    }
}

pub(crate) fn ensure_out_dir(out_dir: &Path) -> Result<(), ConfigError> {
    fs::create_dir_all(out_dir).map_err(|e| {
        ConfigError(format!(
            "failed to create output directory {}: {e}",
            out_dir.display()
        ))
    })
}

pub(crate) fn classify_net_error(err: &NetError) -> FailKind {
    match err {
        NetError::NotFound(_)
        | NetError::HttpStatus {
            status: 404 | 410, ..
        } => FailKind::Permanent,
        _ => FailKind::Transient,
    }
}

pub(crate) fn allocate_unique_path(
    out_dir: &Path,
    meta: &PaperMeta,
    id: &DocumentId,
    ext: &str,
    used_paths: &mut HashSet<PathBuf>,
) -> PathBuf {
    let base_name = SafeFilename::from_paper(meta, ext);
    let candidate = out_dir.join(base_name.as_str());
    if used_paths.insert(candidate.clone()) {
        return candidate;
    }
    let stem = base_name
        .as_str()
        .strip_suffix(&format!(".{ext}"))
        .unwrap_or(base_name.as_str());
    let safe_id = id.disambiguator();
    let with_id = out_dir.join(format!("{stem}_{safe_id}.{ext}"));
    if used_paths.insert(with_id.clone()) {
        return with_id;
    }
    for n in 2u32.. {
        let numbered = out_dir.join(format!("{stem}_{safe_id}_{n}.{ext}"));
        if used_paths.insert(numbered.clone()) {
            return numbered;
        }
    }
    unreachable!("u32 sequence exhausted")
}

pub(crate) fn refuse_symlink_or_dir(path: &Path) -> Result<(), PaperError> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => Err(PaperError::transient(format!(
            "refusing to overwrite symlink {}",
            path.display()
        ))),
        Ok(m) if !m.is_file() => Err(PaperError::transient(format!(
            "refusing to overwrite non-regular file {}",
            path.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(PaperError::transient(format!(
            "failed to stat {}: {e}",
            path.display()
        ))),
    }
}

pub(crate) fn create_temp_sibling(
    out_dir: &Path,
    ext: &str,
) -> Result<(PathBuf, File), PaperError> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = out_dir.join(format!(".arxiv2pb-{pid}-{seq}.{ext}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(PaperError::transient(format!(
                    "failed to create temp file {}: {e}",
                    tmp.display()
                )));
            }
        }
    }
    Err(PaperError::transient(
        "failed to allocate unique temp output file".to_owned(),
    ))
}

pub(crate) fn commit_temp(tmp_path: &Path, dest: &Path) -> Result<(), PaperError> {
    if let Err(err) = refuse_symlink_or_dir(dest) {
        let _ = fs::remove_file(tmp_path);
        return Err(err);
    }
    if let Err(e) = fs::rename(tmp_path, dest) {
        return Err(cleanup_io(
            tmp_path,
            format!("failed to finalize {}: {e}", dest.display()),
        ));
    }
    Ok(())
}

pub(crate) fn cleanup_io(tmp_path: &Path, message: String) -> PaperError {
    let _ = fs::remove_file(tmp_path);
    PaperError::transient(message)
}

pub(crate) fn write_pdf(
    meta: &PaperMeta,
    id: &DocumentId,
    out_dir: &Path,
    bytes: &[u8],
    used_paths: &mut HashSet<PathBuf>,
) -> Result<PathBuf, PaperError> {
    let dest = allocate_unique_path(out_dir, meta, id, "pdf", used_paths);
    refuse_symlink_or_dir(&dest)?;
    let (tmp_path, mut file) = create_temp_sibling(out_dir, "pdf")?;
    if let Err(e) = file.write_all(bytes).and_then(|()| file.flush()) {
        return Err(cleanup_io(
            &tmp_path,
            format!("failed to write {}: {e}", dest.display()),
        ));
    }
    drop(file);
    commit_temp(&tmp_path, &dest)?;
    Ok(dest)
}

pub(crate) enum FileReadErr {
    Changed(String),
    Failed(String),
}

pub(crate) fn verify_same_regular_file(
    lmeta: &fs::Metadata,
    other: &fs::Metadata,
    label: &str,
) -> Result<(), FileReadErr> {
    if !other.is_file() {
        return Err(FileReadErr::Failed(format!("{label}: not a regular file")));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != other.dev() || lmeta.ino() != other.ino() {
            return Err(FileReadErr::Changed(format!(
                "{label}: file changed during open"
            )));
        }
    }
    #[cfg(not(unix))]
    let _ = lmeta;
    Ok(())
}

pub(crate) fn read_verified_file_bounded(
    path: &Path,
    lmeta: &fs::Metadata,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>, FileReadErr> {
    let file = File::open(path).map_err(|e| FileReadErr::Failed(format!("{label}: open: {e}")))?;
    let fmeta = file
        .metadata()
        .map_err(|e| FileReadErr::Failed(format!("{label}: stat: {e}")))?;
    verify_same_regular_file(lmeta, &fmeta, label)?;
    let limit_u64 = limit as u64;
    if fmeta.len() > limit_u64 {
        return Err(FileReadErr::Failed(format!(
            "{label}: exceeds {limit} byte limit"
        )));
    }
    let cap = usize::try_from(fmeta.len()).unwrap_or(limit).min(limit);
    let mut bytes = Vec::with_capacity(cap);
    file.take(limit_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| FileReadErr::Failed(format!("{label}: read: {e}")))?;
    if bytes.len() > limit {
        return Err(FileReadErr::Failed(format!(
            "{label}: exceeds {limit} byte limit"
        )));
    }
    Ok(bytes)
}
