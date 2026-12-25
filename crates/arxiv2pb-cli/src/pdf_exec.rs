//! Sibling `arxiv2pb-pdf` binary discovery, PDF magic sniffing, and handoff.

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::cli::CliMathFormat;
use crate::local_cmd::{LocalConvertArgs, map_read_err, permanent};
use crate::output::{PaperError, verify_same_regular_file};

const PDF_BIN: &str = if cfg!(windows) {
    "arxiv2pb-pdf.exe"
} else {
    "arxiv2pb-pdf"
};
const PDF_MAGIC: &[u8; 5] = b"%PDF-";

pub(crate) fn has_pdf_magic(
    path: &Path,
    lmeta: &fs::Metadata,
    label: &str,
) -> Result<bool, PaperError> {
    let file = File::open(path).map_err(|e| permanent(format!("{label}: open: {e}")))?;
    let fmeta = file
        .metadata()
        .map_err(|e| permanent(format!("{label}: stat: {e}")))?;
    verify_same_regular_file(lmeta, &fmeta, label).map_err(map_read_err)?;
    let mut header = [0u8; PDF_MAGIC.len()];
    let mut filled = 0usize;
    let mut reader = file.take(PDF_MAGIC.len() as u64);
    while filled < header.len() {
        let n = reader
            .read(&mut header[filled..])
            .map_err(|e| permanent(format!("{label}: read: {e}")))?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled == header.len() && &header == PDF_MAGIC)
}

pub(crate) fn run_pdf_sibling(
    path: &Path,
    local: &LocalConvertArgs<'_>,
    verbose: bool,
) -> Result<(), PaperError> {
    let label = path.display();
    let Some(bin) = find_pdf_binary() else {
        return Err(permanent(format!(
            "{label}: local PDF conversion requires the companion `arxiv2pb-pdf` binary, \
             which was not found next to `arxiv2pb` or on PATH. Build the PDF image with: \
             docker build --target pdf -t arxiv2pb-pdf:local ."
        )));
    };
    let mut cmd = Command::new(&bin);
    cmd.stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    append_pdf_args(&mut cmd, local, verbose, path);
    let status = cmd.status().map_err(|e| {
        PaperError::transient(format!("{label}: failed to launch {}: {e}", bin.display()))
    })?;
    if status.success() {
        return Ok(());
    }
    let detail = match status.code() {
        Some(code) => format!("exit code {code}"),
        None => "terminated by signal".to_owned(),
    };
    Err(permanent(format!(
        "{label}: `arxiv2pb-pdf` failed ({detail})"
    )))
}

fn append_pdf_args(cmd: &mut Command, local: &LocalConvertArgs<'_>, verbose: bool, path: &Path) {
    cmd.arg("-o").arg(&local.opts.output);
    if local.opts.mathml {
        cmd.arg("--mathml");
    } else {
        let fmt = match local.opts.math_format {
            CliMathFormat::Png => "png",
            CliMathFormat::Svg => "svg",
            CliMathFormat::Mathml => "mathml",
        };
        cmd.args(["--math-format", fmt]);
    }
    if local.opts.color_figures {
        cmd.arg("--color-figures");
    }
    if local.opts.no_pdf {
        cmd.arg("--no-pdf");
    }
    if let Some(title) = local.title {
        cmd.arg(format!("--title={title}"));
    }
    for author in local.authors {
        cmd.arg(format!("--author={author}"));
    }
    if let Some(published) = local.published {
        cmd.arg(format!("--published={published}"));
    }
    if local.online {
        cmd.arg("--online");
    }
    if local.send {
        cmd.arg("--send");
    }
    if verbose {
        cmd.arg("--verbose");
    }
    cmd.arg("--").arg(path);
}

fn find_pdf_binary() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join(PDF_BIN);
        if is_executable_file(&sibling) {
            return Some(sibling);
        }
    }
    find_in_path(PDF_BIN)
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .filter(|dir| !dir.as_os_str().is_empty() && dir.is_absolute())
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}
