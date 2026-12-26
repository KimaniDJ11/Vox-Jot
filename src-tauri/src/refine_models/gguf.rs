//! GGUF preparation uses the shared immutable publisher plan and installation
//! transaction. No discovery, hashing or transfer is performed during inference.
use crate::artifact_download::{hf::HfInstallFile, hf::HfSource, ProgressCallback};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{atomic::AtomicBool, Arc},
};

pub(crate) const INSTALL_DIRECTORY: &str = "gguf";

pub(crate) fn storage_key(id: &str) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    if id.trim().is_empty()
        || id != id.trim()
        || id.len() > 1024
        || id.chars().any(char::is_control)
    {
        return Err("Choose a nonempty model identifier without surrounding whitespace or control characters.".into());
    }
    Ok(hex::encode(Sha256::digest(id.as_bytes())))
}

pub(crate) fn install_directory(root: &Path, id: &str) -> Result<PathBuf, String> {
    Ok(root.join(INSTALL_DIRECTORY).join(storage_key(id)?))
}

pub(crate) fn is_managed_path(relative: &Path) -> bool {
    let mut parts = relative.components();
    parts
        .next()
        .is_some_and(|p| p.as_os_str() == INSTALL_DIRECTORY)
        && parts
            .next()
            .and_then(|p| p.as_os_str().to_str())
            .is_some_and(|key| key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit()))
}

struct Plan {
    entry: String,
    files: Vec<HfInstallFile>,
}

struct Split<'a> {
    prefix: &'a str,
    index: usize,
    total: usize,
}

fn split(path: &str) -> Option<Split<'_>> {
    let stem = path.get(..path.len().checked_sub(5)?)?;
    let (head, total) = stem.rsplit_once("-of-")?;
    let (prefix, index) = head.rsplit_once('-')?;
    if index.len() != 5 || total.len() != 5 {
        return None;
    }
    Some(Split {
        prefix,
        index: index.parse().ok()?,
        total: total.parse().ok()?,
    })
}

pub(crate) fn is_entry(path: &str) -> bool {
    split(path).is_none_or(|part| part.index == 1)
}

fn usable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    lower.ends_with(".gguf")
        && !lower.contains("mmproj")
        && !lower.contains("imatrix")
        && Path::new(path)
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| !name.starts_with('.'))
}

fn checked_request(requested: Option<&str>) -> Result<Option<&str>, String> {
    let requested = requested.map(str::trim).filter(|s| !s.is_empty());
    if let Some(path) = requested {
        crate::artifact_download::hf::validate_relative(path)?;
        if path.chars().any(char::is_control) || !usable(path) {
            return Err(
                "Choose a visible GGUF model file, excluding projection/importance files.".into(),
            );
        }
    }
    Ok(requested)
}

impl Plan {
    fn select(mut files: Vec<HfInstallFile>, requested: Option<&str>) -> Result<Self, String> {
        let requested = checked_request(requested)?;
        let preference = ["q4_k_m", "q4_0", "q5_k_m", "q6_k", "q8_0", "bf16"];
        files.sort_by_key(|file| {
            let lower = file.relative.to_ascii_lowercase();
            (
                preference
                    .iter()
                    .position(|q| lower.contains(q))
                    .unwrap_or(preference.len()),
                lower,
            )
        });
        let chosen = match requested {
            Some(path) => files.iter().find(|f| f.relative == path),
            None => files
                .iter()
                .find(|f| usable(&f.relative) && is_entry(&f.relative)),
        }
        .ok_or("The publisher manifest does not contain the requested usable GGUF model.")?;
        let mut selected = if let Some(part) = split(&chosen.relative) {
            if part.total == 0 || part.total > 4096 || part.index == 0 || part.index > part.total {
                return Err("The GGUF split-file manifest is invalid.".into());
            }
            let prefix = part.prefix.to_string();
            let total = part.total;
            let mut shards = Vec::with_capacity(total);
            for index in 1..=total {
                let name = format!("{prefix}-{index:05}-of-{total:05}.gguf");
                let file = files
                    .iter()
                    .find(|f| f.relative == name)
                    .cloned()
                    .ok_or("The publisher manifest is missing a required GGUF shard.")?;
                shards.push(file);
            }
            shards
        } else {
            vec![chosen.clone()]
        };
        for file in &mut selected {
            crate::artifact_download::hf::validate_relative(&file.relative)?;
            if file.relative.chars().any(char::is_control) {
                return Err("The GGUF publisher path contains control characters.".into());
            }
            // Preserve the full pinned publisher URL while materializing one
            // bounded local layout. GGUF shard siblings stay adjacent and even
            // deeply nested publisher names remain discoverable after restart.
            file.relative = Path::new(&file.relative)
                .file_name()
                .and_then(|s| s.to_str())
                .ok_or("The GGUF publisher filename is invalid.")?
                .to_string();
        }
        let entry = selected[0].relative.clone();
        Ok(Self {
            entry,
            files: selected,
        })
    }
}

fn validate_header(path: &Path) -> Result<(), String> {
    let mut file = std::fs::File::open(path).map_err(|_| "A required GGUF file is missing.")?;
    let mut header = [0_u8; 24];
    file.read_exact(&mut header)
        .map_err(|_| "The GGUF header is truncated.")?;
    let version = u32::from_le_bytes(header[4..8].try_into().unwrap());
    let tensors = u64::from_le_bytes(header[8..16].try_into().unwrap());
    let metadata = u64::from_le_bytes(header[16..24].try_into().unwrap());
    if &header[..4] != b"GGUF"
        || !matches!(version, 2 | 3)
        || tensors == 0
        || metadata == 0
        || file.metadata().map_err(|e| e.to_string())?.len() <= 24
    {
        return Err(
            "The published file is not a supported GGUF model with tensors and metadata.".into(),
        );
    }
    Ok(())
}

/// Preserve the installed publisher's entire split layout during server import.
/// The entry alone is not the model when its manifest selected multiple shards.
pub(crate) fn files_for_entry(entry: &Path) -> Result<Vec<PathBuf>, String> {
    let name = entry
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid GGUF entry filename.")?;
    let parent = entry.parent().ok_or("Invalid GGUF import folder.")?;
    let files = if let Some(part) = split(name) {
        if part.index != 1 || part.total == 0 || part.total > 4096 {
            return Err("The GGUF import must start with the first shard of a valid model.".into());
        }
        (1..=part.total)
            .map(|index| {
                parent.join(format!(
                    "{}-{index:05}-of-{:05}.gguf",
                    part.prefix, part.total
                ))
            })
            .collect()
    } else {
        if !usable(name) {
            return Err("Choose a usable GGUF entry file for import.".into());
        }
        vec![entry.to_path_buf()]
    };
    for file in &files {
        let metadata = std::fs::symlink_metadata(file)
            .map_err(|_| "A required GGUF import shard is missing.")?;
        if !metadata.is_file() {
            return Err("GGUF import files must be regular files, without symlinks.".into());
        }
        validate_header(file)?;
    }
    Ok(files)
}

pub(crate) async fn install(
    target: &Path,
    id: &str,
    repo: &str,
    requested: Option<&str>,
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressCallback>,
) -> Result<PathBuf, String> {
    let source = HfSource::managed(crate::speech_analysis::hugging_face_token_for_runtime())?;
    install_from_source(&source, target, id, repo, requested, cancel, progress).await
}

async fn install_from_source(
    source: &HfSource,
    target: &Path,
    id: &str,
    repo: &str,
    requested: Option<&str>,
    cancel: Arc<AtomicBool>,
    progress: Option<ProgressCallback>,
) -> Result<PathBuf, String> {
    let requested = checked_request(requested)?;
    let files = source.files(repo, Some(&cancel), usable).await?;
    let plan = Plan::select(files, requested)?;
    let entry = plan.entry;
    let required: Vec<_> = plan.files.iter().map(|f| f.relative.clone()).collect();
    source
        .install(
            target,
            "refine",
            id,
            plan.files,
            Some(cancel),
            progress,
            move |stage| {
                for path in required {
                    validate_header(&stage.join(path))?;
                }
                Ok(())
            },
        )
        .await?;
    Ok(target.join(entry))
}

#[cfg(test)]
mod tests;
