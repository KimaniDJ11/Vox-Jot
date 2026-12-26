//! One immutable publisher plan, prepared outside alignment and ordinary playback.
use super::*;
use crate::artifact_download::hf::{HfInstallFile, HfSource};
use crate::artifact_install::{verify_file, PublisherDigest, VerifiedSource};
use std::{
    collections::HashSet,
    fs,
    io::{Read, Write},
    sync::LazyLock,
};

#[derive(Serialize, Deserialize)]
pub(super) struct Descriptor {
    schema_version: u32,
    id: String,
    repo: String,
    revision: String,
    files: Vec<ModelFile>,
}
#[derive(Serialize, Deserialize)]
struct ModelFile {
    path: String,
    bytes: u64,
    digest: PublisherDigest,
}
pub(super) fn descriptor() -> &'static Descriptor {
    static MODEL: LazyLock<Descriptor> = LazyLock::new(|| {
        let model: Descriptor = serde_json::from_str(include_str!(
            "../../../../resources/python/reader-alignment-model.json"
        ))
        .expect("bundled Reader alignment model descriptor");
        let mut paths = HashSet::new();
        assert!(
            model.schema_version == 1
                && model.revision.len() == 40
                && model.revision.bytes().all(|b| b.is_ascii_hexdigit())
                && model
                    .files
                    .iter()
                    .all(|f| crate::artifact_install::portable_component(&f.path)
                        && paths.insert(f.path.clone())
                        && f.bytes > 0)
        );
        for name in [
            "config.json",
            "model.bin",
            "tokenizer.json",
            "vocabulary.txt",
        ] {
            assert!(paths.contains(name));
        }
        model
    });
    &MODEL
}
fn files() -> Vec<HfInstallFile> {
    let model = descriptor();
    model
        .files
        .iter()
        .map(|file| HfInstallFile {
            relative: file.path.clone(),
            source: VerifiedSource {
                url: format!(
                    "https://huggingface.co/{}/resolve/{}/{}",
                    model.repo, model.revision, file.path
                ),
                digest: file.digest.clone(),
                bytes: file.bytes,
            },
        })
        .collect()
}
pub(super) fn validate(root: &Path, flag: &Arc<AtomicBool>) -> Result<(), String> {
    check(flag)?;
    let meta = fs::symlink_metadata(root)
        .map_err(|_| "The prepared Reader alignment model is missing.")?;
    if !meta.is_dir() || !super::install::regular(&meta) {
        return Err("Reader alignment model storage is not a regular directory.".into());
    }
    for file in files() {
        let path = root.join(&file.relative);
        let meta =
            fs::symlink_metadata(&path).map_err(|_| "Reader alignment model files are missing.")?;
        if !meta.is_file() || !super::install::regular(&meta) {
            return Err("Reader alignment model files must be regular files.".into());
        }
        verify_file(&path, &file.source, Some(flag))?;
    }
    Ok(())
}
pub(super) fn prepare(root: &Path, flag: &Arc<AtomicBool>) -> Result<(), String> {
    let parent = root.parent().ok_or("Reader generation has no parent.")?;
    let downloads = parent.join(".downloads");
    super::install::directory(&downloads)?;
    let cache = downloads.join(format!("{}-{}", descriptor().id, descriptor().revision));
    if cache.exists() {
        super::install::directory(&cache)?;
    }
    if validate(&cache, flag).is_err() {
        check(flag)?;
        let target = cache.clone();
        let cancelled = flag.clone();
        crate::owned_speech_runtime::speech_block_on(async move {
            let source = HfSource::managed(None)?;
            let validation_flag = cancelled.clone();
            source
                .install(
                    &target,
                    "reader-alignment",
                    &descriptor().id,
                    files(),
                    Some(cancelled),
                    None,
                    move |path| validate(path, &validation_flag),
                )
                .await
                .map(|_| ())
        })??;
    }
    check(flag)?;
    let target = root.join("alignment-model");
    fs::create_dir(&target).map_err(|e| format!("Cannot prepare Reader model files: {e}"))?;
    for file in files() {
        check(flag)?;
        let mut input = crate::artifact_install::open_verified_file(
            &cache.join(&file.relative),
            &file.source,
            Some(flag),
        )?;
        let mut output = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(target.join(&file.relative))
            .map_err(|e| format!("Cannot stage Reader model file: {e}"))?;
        copy_bytes(&mut input, &mut output, flag)?;
        output
            .sync_all()
            .map_err(|e| format!("Cannot persist Reader model file: {e}"))?;
    }
    validate(&target, flag)
}

fn copy_bytes(
    input: &mut impl Read,
    output: &mut impl Write,
    flag: &AtomicBool,
) -> Result<(), String> {
    let mut buffer = vec![0u8; 64 * 1024];
    loop {
        check(flag)?;
        let count = input
            .read(&mut buffer)
            .map_err(|e| format!("Cannot read Reader model: {e}"))?;
        if count == 0 {
            return check(flag);
        }
        check(flag)?;
        output
            .write_all(&buffer[..count])
            .map_err(|e| format!("Cannot stage Reader model: {e}"))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_publisher_plan_has_every_local_inference_file_and_immutable_sources() {
        let model = descriptor();
        assert_eq!(model.id, "reader-whisper-base");
        assert_eq!(model.repo, "Systran/faster-whisper-base");
        assert_eq!(
            model.files.iter().map(|f| f.bytes).sum::<u64>(),
            147_884_932
        );
        assert!(files().iter().all(|f| f
            .source
            .url
            .contains(&format!("/resolve/{}/", model.revision))));
    }
    #[test]
    fn missing_corrupt_or_cancelled_assets_cannot_be_admitted() {
        let root = tempfile::tempdir().unwrap();
        let flag = Arc::new(AtomicBool::new(false));
        assert!(validate(root.path(), &flag).is_err());
        for file in &descriptor().files {
            fs::write(root.path().join(&file.path), "not the publisher bytes").unwrap();
        }
        assert!(validate(root.path(), &flag).is_err());
        flag.store(true, Ordering::Release);
        assert_eq!(validate(root.path(), &flag).unwrap_err(), CANCELLED);
    }
    #[test]
    fn model_copy_observes_cancellation_before_publishing_the_next_chunk() {
        let cancelled = AtomicBool::new(false);
        struct CancelOnRead<'a>(&'a AtomicBool);
        impl Read for CancelOnRead<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
                buffer.fill(7);
                self.0.store(true, Ordering::Release);
                Ok(buffer.len())
            }
        }
        let mut output = Vec::new();
        assert_eq!(
            copy_bytes(&mut CancelOnRead(&cancelled), &mut output, &cancelled).unwrap_err(),
            CANCELLED
        );
        assert!(output.is_empty());
        let cancelled = AtomicBool::new(false);
        let bytes = vec![3; 200_000];
        copy_bytes(&mut bytes.as_slice(), &mut output, &cancelled).unwrap();
        assert_eq!(output, bytes);
    }
}
