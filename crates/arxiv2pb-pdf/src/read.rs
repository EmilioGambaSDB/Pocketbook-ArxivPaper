//! Symlink/TOCTOU-safe bounded PDF reader and atomic sibling temp file writer.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Read as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use arxiv2pb_core::{DocumentId, Limits, PaperMeta, SafeFilename};

static TMP_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn ensure_out_dir(out_dir: &Path) -> Result<(), String> {
    fs::create_dir_all(out_dir).map_err(|e| {
        format!(
            "failed to create output directory {}: {e}",
            out_dir.display()
        )
    })
}

pub(crate) fn read_local_pdf_bounded(path: &Path) -> Result<Vec<u8>, String> {
    let label = path.display().to_string();
    let lmeta =
        fs::symlink_metadata(path).map_err(|e| format!("{label}: failed to stat input: {e}"))?;
    if lmeta.file_type().is_symlink() || !lmeta.is_file() {
        return Err(format!(
            "{label}: refusing non-regular or symlinked input file"
        ));
    }
    let bytes = read_verified_file_bounded(path, &lmeta, Limits::MAX_PDF_BYTES, &label)?;
    if !bytes.starts_with(b"%PDF-") {
        return Err(format!("{label}: file does not start with %PDF- header"));
    }
    Ok(bytes)
}

fn verify_same_regular_file(
    lmeta: &fs::Metadata,
    other: &fs::Metadata,
    label: &str,
) -> Result<(), String> {
    if !other.is_file() {
        return Err(format!("{label}: not a regular file"));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if lmeta.dev() != other.dev() || lmeta.ino() != other.ino() {
            return Err(format!("{label}: file changed during open"));
        }
    }
    #[cfg(not(unix))]
    let _ = lmeta;
    Ok(())
}

fn read_verified_file_bounded(
    path: &Path,
    lmeta: &fs::Metadata,
    limit: usize,
    label: &str,
) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|e| format!("{label}: open: {e}"))?;
    let fmeta = file.metadata().map_err(|e| format!("{label}: stat: {e}"))?;
    verify_same_regular_file(lmeta, &fmeta, label)?;
    let limit_u64 = limit as u64;
    if fmeta.len() > limit_u64 {
        return Err(format!("{label}: exceeds {limit} byte limit"));
    }
    let cap = usize::try_from(fmeta.len()).unwrap_or(limit).min(limit);
    let mut bytes = Vec::with_capacity(cap);
    file.take(limit_u64.saturating_add(1))
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{label}: read: {e}"))?;
    if bytes.len() > limit {
        return Err(format!("{label}: exceeds {limit} byte limit"));
    }
    Ok(bytes)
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
    for n in 2u32..=u32::MAX {
        let numbered = out_dir.join(format!("{stem}_{safe_id}_{n}.{ext}"));
        if used_paths.insert(numbered.clone()) {
            return numbered;
        }
    }
    with_id
}

pub(crate) fn refuse_symlink_or_dir(path: &Path) -> Result<(), String> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.file_type().is_symlink() => {
            Err(format!("refusing to overwrite symlink {}", path.display()))
        }
        Ok(m) if !m.is_file() => Err(format!(
            "refusing to overwrite non-regular file {}",
            path.display()
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("failed to stat {}: {e}", path.display())),
    }
}

pub(crate) fn create_temp_sibling(out_dir: &Path, ext: &str) -> Result<(PathBuf, File), String> {
    let pid = std::process::id();
    for _ in 0..16 {
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = out_dir.join(format!(".arxiv2pb-{pid}-{seq}.{ext}.tmp"));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(file) => return Ok((tmp, file)),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => {
                return Err(format!("failed to create temp file {}: {e}", tmp.display()));
            }
        }
    }
    Err("failed to allocate unique temp output file".to_owned())
}

pub(crate) fn commit_temp(tmp_path: &Path, dest: &Path) -> Result<(), String> {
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

pub(crate) fn cleanup_io(tmp_path: &Path, message: String) -> String {
    let _ = fs::remove_file(tmp_path);
    message
}
