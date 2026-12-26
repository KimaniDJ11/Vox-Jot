use super::*;

#[cfg(unix)]
fn runtime_tar(path: &Path, entries: &[(&str, &[u8], Option<(&str, bool)>)]) -> VerifiedSource {
    let encoder =
        flate2::write::GzEncoder::new(File::create(path).unwrap(), flate2::Compression::default());
    let mut tar = tar::Builder::new(encoder);
    for (name, bytes, link) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o755);
        if let Some((target, hard)) = link {
            header.set_entry_type(if *hard {
                tar::EntryType::Link
            } else {
                tar::EntryType::Symlink
            });
            header.set_link_name(target).unwrap();
            header.set_size(0);
        } else {
            header.set_entry_type(tar::EntryType::Regular);
            header.set_size(bytes.len() as u64);
        }
        header.set_cksum();
        tar.append_data(&mut header, name, *bytes).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
    source(path)
}

#[cfg(unix)]
#[test]
fn confined_runtime_links_preserve_python_library_aliases_hard_links_and_relocation() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("runtime.tar.gz");
    let publisher = runtime_tar(
        &archive,
        &[
            (".python/bin/python3", b"", Some(("python3.11", false))),
            ("python", b"", Some((".python/bin/python3", false))),
            ("lib/alias", b"", Some(("library", false))),
            ("lib/hard", b"", Some(("lib/forward", true))),
            ("lib/forward", b"", Some(("lib/library", true))),
            ("lib64", b"", Some(("lib", false))),
            (".python/bin/python3.11", b"interpreter", None),
            ("lib/library", b"dylib", None),
        ],
    );
    let target = prior(root.path());
    let mut tx = DirectoryInstall::begin(&target, "runtime", None).unwrap();
    tx.extract_runtime_archive(&archive, &publisher).unwrap();
    tx.activate(vec![publisher], |stage| {
        assert_eq!(fs::read(stage.join("python")).unwrap(), b"interpreter");
        Ok(())
    })
    .unwrap();
    assert_eq!(fs::read(target.join("lib64/alias")).unwrap(), b"dylib");
    assert_eq!(fs::read(target.join("lib/hard")).unwrap(), b"dylib");
    assert!(target
        .join("python")
        .canonicalize()
        .unwrap()
        .starts_with(target.canonicalize().unwrap()));
    assert!(fs::symlink_metadata(target.join("python"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[cfg(unix)]
#[test]
fn runtime_links_reject_absolute_escape_cycles_dangling_collisions_and_traversal_writes() {
    let cases: Vec<Vec<(&str, &[u8], Option<(&str, bool)>)>> = vec![
        vec![("link", b"", Some(("/tmp/escape", false)))],
        vec![("bin/link", b"", Some(("../../escape", false)))],
        vec![("link", b"", Some(("missing", false)))],
        vec![
            ("a", b"", Some(("b", false))),
            ("b", b"", Some(("a", false))),
        ],
        vec![("a", b"", Some(("b", true))), ("b", b"", Some(("a", true)))],
        vec![
            ("link", b"existing", None),
            ("link", b"", Some(("file", false))),
            ("file", b"source", None),
        ],
        vec![
            ("dir", b"", Some((".", false))),
            ("dir/write", b"payload", None),
        ],
        vec![
            ("dir", b"", Some((".", false))),
            ("dir/link", b"", Some(("../file", false))),
            ("file", b"safe", None),
        ],
    ];
    for entries in cases {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join("bad.tar.gz");
        let publisher = runtime_tar(&archive, &entries);
        let target = prior(root.path());
        let mut tx = DirectoryInstall::begin(&target, "runtime", None).unwrap();
        assert!(tx.extract_runtime_archive(&archive, &publisher).is_err());
        assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    }
}

#[cfg(unix)]
#[test]
fn ordinary_archive_mode_still_rejects_even_confined_runtime_links() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("runtime.tar.gz");
    let publisher = runtime_tar(
        &archive,
        &[
            ("binary", b"binary", None),
            ("alias", b"", Some(("binary", false))),
        ],
    );
    let target = root.path().join("stage");
    fs::create_dir(&target).unwrap();
    assert!(extract_verified_archive(&archive, &target, &publisher, None).is_err());
}

#[cfg(unix)]
#[test]
fn runtime_ingest_excludes_os_metadata_without_permitting_traversal() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("runtime.tar.gz");
    let publisher = runtime_tar(
        &archive,
        &[
            ("._.", b"metadata", None),
            ("__MACOSX/._runtime", b"metadata", None),
            ("binary", b"binary", None),
        ],
    );
    let target = root.path().join("runtime");
    let mut tx = DirectoryInstall::begin(&target, "runtime", None).unwrap();
    tx.extract_runtime_archive(&archive, &publisher).unwrap();
    let receipt = tx.activate(vec![publisher], |_| Ok(())).unwrap();
    assert_eq!(receipt.files, 1);
    assert_eq!(receipt.bytes, 6);
    assert!(!target.join("._.").exists());
    assert!(!target.join("__MACOSX").exists());
    assert!(safe_path_with_metadata(Path::new("../__MACOSX/._outside"), true).is_err());
}
use crate::artifact_install::{DirectoryInstall, PublisherDigest};
use sha2::{Digest, Sha256};
use std::sync::atomic::Ordering;

fn source(path: &Path) -> VerifiedSource {
    let bytes = fs::read(path).unwrap();
    VerifiedSource::new(
        "https://publisher.test/bundle".into(),
        hex::encode(Sha256::digest(&bytes)),
        bytes.len() as u64,
    )
    .unwrap()
}
fn tar_file(path: &Path, entries: &[(&str, tar::EntryType, &[u8])]) {
    let output = File::create(path).unwrap();
    let gzip = flate2::write::GzEncoder::new(output, flate2::Compression::default());
    let mut tar = tar::Builder::new(gzip);
    for (name, kind, body) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_mode(0o6755);
        header.set_size(body.len() as u64);
        header.set_entry_type(*kind);
        if kind.is_symlink() || kind.is_hard_link() {
            header.set_link_name("../../outside").unwrap();
        }
        header.set_cksum();
        tar.append_data(&mut header, name, *body).unwrap();
    }
    tar.into_inner().unwrap().finish().unwrap();
}
fn prior(root: &Path) -> PathBuf {
    let target = root.join("installed");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("working"), "prior").unwrap();
    target
}

#[test]
fn real_tar_and_zip_extract_validate_then_activate_without_privileged_permissions() {
    for extension in ["tar.gz", "zip"] {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join(format!("bundle.{extension}"));
        if extension == "tar.gz" {
            tar_file(
                &archive,
                &[("runtime/bin/tool", tar::EntryType::Regular, b"executable")],
            );
        } else {
            let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
            zip.start_file(
                "runtime/bin/tool",
                zip::write::SimpleFileOptions::default().unix_permissions(0o6755),
            )
            .unwrap();
            zip.write_all(b"executable").unwrap();
            zip.finish().unwrap();
        }
        let target = prior(root.path());
        let tx = DirectoryInstall::begin(&target, "runtime", None).unwrap();
        let source = source(&archive);
        extract_verified_archive(&archive, tx.stage(), &source, None).unwrap();
        tx.activate(vec![source], |stage| {
            assert_eq!(
                fs::read(stage.join("runtime/bin/tool")).unwrap(),
                b"executable"
            );
            assert!(target.join("working").exists());
            Ok(())
        })
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(target.join("runtime/bin/tool"))
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o7777,
                0o755
            );
        }
    }
}

#[test]
fn wrong_digest_truncated_archive_and_missing_requirements_preserve_prior() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("bundle.tar.gz");
    tar_file(&archive, &[("data", tar::EntryType::Regular, b"new")]);
    let target = prior(root.path());
    let mut expected = source(&archive);
    expected.digest = PublisherDigest::Sha256("0".repeat(64));
    let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
    assert!(extract_verified_archive(&archive, tx.stage(), &expected, None).is_err());
    drop(tx);
    let bytes = fs::read(&archive).unwrap();
    fs::write(&archive, &bytes[..bytes.len() - 5]).unwrap();
    let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
    assert!(extract_verified_archive(&archive, tx.stage(), &source(&archive), None).is_err());
    drop(tx);
    tar_file(&archive, &[("data", tar::EntryType::Regular, b"new")]);
    let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
    let expected = source(&archive);
    extract_verified_archive(&archive, tx.stage(), &expected, None).unwrap();
    assert!(tx
        .activate(vec![expected], |_| Err("missing model weights".into()))
        .is_err());
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
}

#[test]
fn links_special_files_duplicates_and_zip_traversal_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("bundle.tar.gz");
    let target = prior(root.path());
    for kind in [
        tar::EntryType::Symlink,
        tar::EntryType::Link,
        tar::EntryType::Fifo,
        tar::EntryType::Char,
        tar::EntryType::Block,
    ] {
        tar_file(&archive, &[("escape", kind, b"")]);
        let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
        assert!(extract_verified_archive(&archive, tx.stage(), &source(&archive), None).is_err());
    }
    let entries = vec![
        ("dup", tar::EntryType::Regular, &b"one"[..]),
        ("dup", tar::EntryType::Regular, &b"two"[..]),
    ];
    tar_file(&archive, &entries);
    let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
    assert!(extract_verified_archive(&archive, tx.stage(), &source(&archive), None).is_err());
    drop(tx);
    let archive = root.path().join("bundle.zip");
    let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
    zip.start_file("../escape", zip::write::SimpleFileOptions::default())
        .unwrap();
    zip.write_all(b"escape").unwrap();
    zip.finish().unwrap();
    let tx = DirectoryInstall::begin(&target, "model", None).unwrap();
    assert!(extract_verified_archive(&archive, tx.stage(), &source(&archive), None).is_err());
    assert!(!root.path().join("escape").exists());
    assert!(target.join("working").exists());
}

#[test]
fn model_tar_and_zip_exclude_metadata_from_payload_and_receipt() {
    for extension in ["tar.gz", "zip"] {
        let root = tempfile::tempdir().unwrap();
        let archive = root.path().join(format!("model.{extension}"));
        let entries = [
            ("._model", &b"metadata"[..]),
            ("__MACOSX/._model", &b"metadata"[..]),
            ("model/config.json", &b"{}"[..]),
        ];
        if extension == "tar.gz" {
            tar_file(
                &archive,
                &entries.map(|(name, body)| (name, tar::EntryType::Regular, body)),
            );
        } else {
            let mut zip = zip::ZipWriter::new(File::create(&archive).unwrap());
            for (name, body) in entries {
                zip.start_file(name, zip::write::SimpleFileOptions::default())
                    .unwrap();
                zip.write_all(body).unwrap();
            }
            zip.finish().unwrap();
        }
        let destination = root.path().join("installed");
        let tx = DirectoryInstall::begin(&destination, "model", None).unwrap();
        let publisher = source(&archive);
        extract_verified_archive(&archive, tx.stage(), &publisher, None).unwrap();
        let receipt = tx.activate(vec![publisher], |_| Ok(())).unwrap();
        assert_eq!(receipt.files, 1);
        assert_eq!(receipt.bytes, 2);
        assert!(!destination.join("._model").exists());
        assert!(!destination.join("__MACOSX").exists());
        assert!(destination.join("model/config.json").is_file());
    }
}

#[test]
fn excluded_tar_metadata_still_consumes_the_bounded_expansion_budget() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("model.tar.gz");
    tar_file(
        &archive,
        &[("__MACOSX/._model", tar::EntryType::Regular, b"metadata")],
    );
    let destination = root.path().join("stage");
    fs::create_dir(&destination).unwrap();
    let input = tar::Archive::new(flate2::read::GzDecoder::new(File::open(archive).unwrap()));
    assert!(unpack_tar(input, &destination, None, &mut 1, false).is_err());
    assert!(!destination.join("__MACOSX").exists());
}

#[test]
fn archive_cancellation_and_portable_path_rules_are_permanent() {
    for path in [
        "../outside",
        "/outside",
        "foo/../../outside",
        "C:\\outside",
        "dir\\escape",
        "dir/._meta",
        ".vox-jot-install.json",
    ] {
        assert!(safe_path(Path::new(path)).is_err(), "{path}");
    }
    assert_eq!(
        safe_path(Path::new("./runtime/bin/tool")).unwrap(),
        PathBuf::from("runtime/bin/tool")
    );
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("bundle.tar.gz");
    tar_file(
        &archive,
        &[("data", tar::EntryType::Regular, &vec![1; 1024 * 1024])],
    );
    let flag = Arc::new(AtomicBool::new(false));
    let tx =
        DirectoryInstall::begin(&root.path().join("model"), "model", Some(flag.clone())).unwrap();
    flag.store(true, Ordering::Release);
    assert_eq!(
        extract_verified_archive(&archive, tx.stage(), &source(&archive), Some(&flag)).unwrap_err(),
        crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE
    );
}

#[test]
fn archive_and_publisher_paths_share_portable_device_and_alias_rejection() {
    for name in [
        "NUL",
        "aux.json",
        "folder/COM1.bin",
        "LPT².txt",
        "folder/trailing.",
        "trailing ",
        "invalid?.bin",
    ] {
        assert!(
            super::safe_path(std::path::Path::new(name)).is_err(),
            "{name}"
        );
        assert!(
            crate::artifact_download::hf::validate_relative(name).is_err(),
            "{name}"
        );
    }
    for name in [
        "model.safetensors",
        "tokenizer.json",
        "folder/weights-00001.bin",
        "auxiliary/config.json",
    ] {
        assert!(super::safe_path(std::path::Path::new(name)).is_ok());
        assert!(crate::artifact_download::hf::validate_relative(name).is_ok());
    }
}

#[test]
fn tgz_and_zstd_use_the_same_verified_confined_archive_parser() {
    let root = tempfile::tempdir().unwrap();
    for extension in ["tgz", "tar.zst"] {
        let path = root.path().join(format!("runtime.{extension}"));
        let mut tar = tar::Builder::new(Vec::new());
        let mut header = tar::Header::new_gnu();
        header.set_size(4);
        header.set_mode(0o644);
        header.set_cksum();
        tar.append_data(&mut header, "file", b"data".as_slice())
            .unwrap();
        let bytes = tar.into_inner().unwrap();
        let compressed = if extension == "tar.zst" {
            zstd::stream::encode_all(bytes.as_slice(), 1).unwrap()
        } else {
            use std::io::Write;
            let mut encoder =
                flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
            encoder.write_all(&bytes).unwrap();
            encoder.finish().unwrap()
        };
        fs::write(&path, compressed).unwrap();
        let stage = root.path().join(extension);
        fs::create_dir(&stage).unwrap();
        extract_verified_archive(&path, &stage, &source(&path), None).unwrap();
        assert_eq!(fs::read(stage.join("file")).unwrap(), b"data");
    }
}
