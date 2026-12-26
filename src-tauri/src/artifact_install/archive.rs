use super::{open_verified_file, VerifiedSource};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

pub(super) mod links;

/// Only a private, empty staging directory may be extracted into. The verified
/// compressed source never writes to the live installation.
pub(crate) fn extract_verified_archive(
    archive_path: &Path,
    destination: &Path,
    source: &VerifiedSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    extract(archive_path, destination, source, cancel, false)
}

pub(super) fn extract_runtime_archive(
    archive_path: &Path,
    destination: &Path,
    source: &VerifiedSource,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(), String> {
    extract(archive_path, destination, source, cancel, true)
}

fn extract(
    archive_path: &Path,
    destination: &Path,
    source: &VerifiedSource,
    cancel: Option<&Arc<AtomicBool>>,
    runtime_links: bool,
) -> Result<(), String> {
    let file = open_verified_file(archive_path, source, cancel)?;
    if fs::read_dir(destination)
        .map_err(|e| e.to_string())?
        .next()
        .is_some()
    {
        return Err("Archive extraction needs empty private staging.".into());
    }
    let name = archive_path.to_string_lossy();
    let mut budget = source.bytes.saturating_mul(100).max(1024 * 1024 * 1024);
    if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
        unpack_tar(
            tar::Archive::new(flate2::read::GzDecoder::new(file)),
            destination,
            cancel,
            &mut budget,
            runtime_links,
        )
    } else if name.ends_with(".tar.bz2") {
        unpack_tar(
            tar::Archive::new(bzip2::read::BzDecoder::new(file)),
            destination,
            cancel,
            &mut budget,
            runtime_links,
        )
    } else if name.ends_with(".tar.zst") {
        unpack_tar(
            tar::Archive::new(
                zstd::stream::read::Decoder::new(file)
                    .map_err(|e| format!("Cannot read Zstd archive: {e}"))?,
            ),
            destination,
            cancel,
            &mut budget,
            runtime_links,
        )
    } else if name.ends_with(".zip") {
        unpack_zip(file, destination, cancel, &mut budget)
    } else {
        Err("Unsupported artifact archive format.".into())
    }
}

fn unpack_tar<R: Read>(
    mut archive: tar::Archive<R>,
    root: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    budget: &mut u64,
    runtime_links: bool,
) -> Result<(), String> {
    let mut links = links::DeferredLinks::default();
    for entry in archive
        .entries()
        .map_err(|e| format!("Cannot read TAR archive: {e}"))?
    {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let mut entry = entry.map_err(|e| format!("Cannot read TAR entry: {e}"))?;
        let kind = entry.header().entry_type();
        if !kind.is_file()
            && !kind.is_dir()
            && !(runtime_links && (kind.is_symlink() || kind.is_hard_link()))
        {
            return Err("Archives must contain only regular files and directories; links and special files are rejected.".into());
        }
        let relative = safe_path_with_metadata(&entry.path().map_err(|e| e.to_string())?, true)?;
        // Verify the whole publisher archive, then exclude OS metadata from
        // every activated payload. Validate paths before filtering so traversal
        // cannot be disguised as an AppleDouble or __MACOSX entry.
        if is_macos_metadata(&relative) {
            copy_bounded(&mut entry, &mut io::sink(), cancel, budget)?;
            continue;
        }
        if relative.as_os_str().is_empty() {
            continue;
        }
        if kind.is_symlink() || kind.is_hard_link() {
            let target = entry
                .link_name()
                .map_err(|e| e.to_string())?
                .ok_or("Runtime archive link is missing its target.")?
                .into_owned();
            links.push(relative, target, kind.is_hard_link())?;
            continue;
        }
        let target = root.join(relative);
        if kind.is_dir() {
            fs::create_dir_all(target)
                .map_err(|e| format!("Cannot create archive directory: {e}"))?;
        } else {
            let mode = entry.header().mode().map_err(|e| e.to_string())?;
            copy_file(&mut entry, &target, mode, cancel, budget)?;
        }
    }
    // Consume the compression trailer as well: an incomplete/corrupt gzip or
    // bzip2 stream must not pass merely because TAR reached its end markers.
    copy_bounded(&mut archive.into_inner(), &mut io::sink(), cancel, budget)?;
    links.create(root, cancel)?;
    Ok(())
}

fn unpack_zip(
    file: File,
    root: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    budget: &mut u64,
) -> Result<(), String> {
    let mut archive =
        zip::ZipArchive::new(file).map_err(|e| format!("Cannot read ZIP archive: {e}"))?;
    for index in 0..archive.len() {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let mut entry = archive
            .by_index(index)
            .map_err(|e| format!("Cannot read ZIP entry: {e}"))?;
        let mode = entry.unix_mode().unwrap_or(0o644);
        let kind = mode & 0o170000;
        if kind != 0 && kind != 0o100000 && kind != 0o040000 {
            return Err("ZIP archives must not contain links or special files.".into());
        }
        let enclosed = entry
            .enclosed_name()
            .ok_or("ZIP archive contains an unsafe path.")?;
        let relative = safe_path_with_metadata(&enclosed, true)?;
        if is_macos_metadata(&relative) {
            copy_bounded(&mut entry, &mut io::sink(), cancel, budget)?;
            continue;
        }
        if relative.as_os_str().is_empty() {
            continue;
        }
        let target = root.join(relative);
        if entry.is_dir() {
            fs::create_dir_all(target).map_err(|e| format!("Cannot create ZIP directory: {e}"))?;
        } else {
            copy_file(&mut entry, &target, mode, cancel, budget)?;
        }
    }
    Ok(())
}

fn copy_file(
    input: &mut impl Read,
    target: &Path,
    mode: u32,
    cancel: Option<&Arc<AtomicBool>>,
    budget: &mut u64,
) -> Result<(), String> {
    fs::create_dir_all(target.parent().ok_or("Invalid archive parent.")?)
        .map_err(|e| e.to_string())?;
    // A duplicate path cannot overwrite a previous file or traverse a link.
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(target)
        .map_err(|e| format!("Cannot create archive file: {e}"))?;
    copy_bounded(input, &mut file, cancel, budget)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(target, fs::Permissions::from_mode(mode & 0o777))
            .map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    let _ = mode;
    Ok(())
}

fn copy_bounded(
    input: &mut impl Read,
    output: &mut impl Write,
    cancel: Option<&Arc<AtomicBool>>,
    budget: &mut u64,
) -> Result<(), String> {
    let mut buffer = vec![0_u8; 256 * 1024];
    loop {
        crate::artifact_download::ensure_download_not_cancelled(cancel)?;
        let n = input
            .read(&mut buffer)
            .map_err(|e| format!("Cannot decode archive: {e}"))?;
        if n == 0 {
            break;
        }
        *budget = budget
            .checked_sub(n as u64)
            .ok_or("Archive exceeds its extraction size limit.")?;
        output
            .write_all(&buffer[..n])
            .map_err(|e| format!("Cannot extract archive: {e}"))?;
    }
    Ok(())
}

fn safe_path(path: &Path) -> Result<PathBuf, String> {
    safe_path_with_metadata(path, false)
}

fn is_macos_metadata(path: &Path) -> bool {
    path.components().any(|part| {
        let name = part.as_os_str().to_string_lossy();
        name.starts_with("._") || name == "__MACOSX"
    })
}

fn safe_path_with_metadata(path: &Path, allow_metadata: bool) -> Result<PathBuf, String> {
    let mut relative = PathBuf::new();
    let mut depth = 0;
    // Excluded AppleDouble records (including the root record `._.`) are
    // drained, never materialized. They still require structural confinement;
    // portable target naming applies to files that can reach the filesystem.
    let excluded_metadata = allow_metadata && is_macos_metadata(path);
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::Normal(name) => {
                let name_text = name.to_string_lossy();
                if name_text.contains(['\\', ':'])
                    || name_text.chars().any(char::is_control)
                    || (!excluded_metadata && !super::portable_component(&name_text))
                    || (!allow_metadata && (name_text == "__MACOSX" || name_text.starts_with("._")))
                    || name_text == super::RECEIPT_FILE
                {
                    return Err(
                        "Archive contains an unsafe, reserved or macOS metadata path.".into(),
                    );
                }
                depth += 1;
                if depth > 64 {
                    return Err("Archive directory nesting is too deep.".into());
                }
                relative.push(name);
            }
            _ => return Err("Archive contains an unsafe path.".into()),
        }
    }
    Ok(relative)
}

#[cfg(test)]
mod tests;
