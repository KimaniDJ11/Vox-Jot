use super::*;
use std::sync::atomic::Ordering;

fn source() -> VerifiedSource {
    VerifiedSource::new("https://publisher.test/model".into(), "a".repeat(64), 3).unwrap()
}
fn prior(root: &Path) -> PathBuf {
    let target = root.join("model");
    fs::create_dir(&target).unwrap();
    fs::write(target.join("working"), "prior").unwrap();
    target
}
fn prepared(target: &Path) -> DirectoryInstall {
    let tx = DirectoryInstall::begin(target, "model-id", None).unwrap();
    fs::write(tx.stage().join("config.json"), "{}").unwrap();
    tx
}

#[test]
fn activation_publishes_payload_and_receipt_together_and_removes_superseded_files() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = prepared(&target);
    let generation = tx.generation.clone();
    let receipt = tx
        .activate(vec![source()], |p| {
            assert!(target.join("working").exists());
            assert_eq!(fs::read(p.join("config.json")).unwrap(), b"{}");
            Ok(())
        })
        .unwrap();
    assert!(!target.join("working").exists());
    assert!(target.join("config.json").exists());
    assert_eq!(receipt.files, 1);
    assert_eq!(receipt.bytes, 2);
    assert_eq!(read_receipt(&target).unwrap().generation, generation);
    assert!(DirectoryInstall::begin(&target, "model-id", None).is_ok());
}

#[test]
fn validation_error_and_cancel_before_commit_preserve_the_previous_installation() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    assert!(prepared(&target)
        .activate(vec![source()], |_| Err("missing weights".into()))
        .unwrap_err()
        .contains("weights"));
    let flag = Arc::new(AtomicBool::new(false));
    let tx = DirectoryInstall::begin(&target, "model-id", Some(flag.clone())).unwrap();
    fs::write(tx.stage().join("data"), "new").unwrap();
    let result = tx.activate(vec![source()], |_| {
        flag.store(true, Ordering::Release);
        Ok(())
    });
    assert_eq!(
        result.unwrap_err(),
        crate::artifact_download::DOWNLOAD_CANCELLED_MESSAGE
    );
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
}

#[test]
fn activation_failure_is_retryable_and_leaves_prior_bytes_and_no_false_receipt() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = prepared(&target);
    assert!(tx
        .activate_using(
            vec![source()],
            |_| Ok(()),
            |_, _, _| Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied))
        )
        .is_err());
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(read_receipt(&target).is_none());
    prepared(&target)
        .activate(vec![source()], |_| Ok(()))
        .unwrap();
    assert!(target.join("config.json").exists());
}

#[test]
fn os_reservation_excludes_same_destination_but_admits_unrelated_models() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("one");
    let tx = DirectoryInstall::begin(&target, "one", None).unwrap();
    assert!(DirectoryInstall::begin(&target, "different-id", None).is_err());
    let peer = DirectoryInstall::begin(&root.path().join("two"), "one", None).unwrap();
    drop(tx);
    assert!(DirectoryInstall::begin(&target, "one", None).is_ok());
    drop(peer);
}

#[cfg(target_os = "macos")]
#[test]
fn disconnected_external_volume_is_never_recreated_as_a_local_directory() {
    let volume = Path::new("/Volumes").join(format!("vox-jot-unmounted-{}", uuid::Uuid::new_v4()));
    assert!(!volume.exists());
    let error = DirectoryInstall::begin(&volume.join("models/runtime"), "runtime", None)
        .err()
        .unwrap();
    assert!(error.contains("disconnected"));
    assert!(!volume.exists());
}

#[test]
fn restart_before_activation_restores_a_moved_prior_directory() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = prepared(&target);
    write_json(
        &tx.journal,
        &Journal {
            generation: tx.generation.clone(),
        },
    )
    .unwrap();
    fs::rename(&tx.target, &tx.previous).unwrap();
    drop(tx);
    let retry = DirectoryInstall::begin(&target, "model-id", None).unwrap();
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
    assert!(!retry.previous.exists());
    assert!(!retry.journal.exists());
}

#[test]
fn restart_after_activation_keeps_new_receipt_and_finishes_cleanup() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = prepared(&target);
    let receipt = InstallReceipt {
        local_import: None,
        schema: 1,
        artifact_id: "model-id".into(),
        generation: tx.generation.clone(),
        sources: vec![source()],
        files: 1,
        bytes: 2,
    };
    write_json(&tx.stage.join(RECEIPT_FILE), &receipt).unwrap();
    write_json(
        &tx.journal,
        &Journal {
            generation: tx.generation.clone(),
        },
    )
    .unwrap();
    replace_directory(&tx.stage, &tx.target, &tx.previous).unwrap();
    drop(tx);
    let retry = DirectoryInstall::begin(&target, "model-id", None).unwrap();
    assert_eq!(
        read_receipt(&target).unwrap().generation,
        receipt.generation
    );
    assert!(!target.join("working").exists());
    assert!(!retry.previous.exists());
    assert!(!retry.journal.exists());
}

#[test]
fn conflicting_recovery_never_discards_either_directory() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = prepared(&target);
    fs::create_dir(&tx.previous).unwrap();
    fs::write(tx.previous.join("saved"), "old").unwrap();
    write_json(
        &tx.journal,
        &Journal {
            generation: tx.generation.clone(),
        },
    )
    .unwrap();
    let previous = tx.previous.clone();
    drop(tx);
    assert!(DirectoryInstall::begin(&target, "model-id", None).is_err());
    assert!(target.join("working").exists());
    assert_eq!(fs::read(previous.join("saved")).unwrap(), b"old");
}

#[test]
fn resumable_staging_belongs_to_one_recipe_and_cannot_supply_a_receipt() {
    let root = tempfile::tempdir().unwrap();
    let target = prior(root.path());
    let tx = DirectoryInstall::resume(&target, "model-id", None, "revision-one").unwrap();
    fs::write(tx.stage().join("part"), "partial").unwrap();
    drop(tx);
    let tx = DirectoryInstall::resume(&target, "model-id", None, "revision-one").unwrap();
    assert!(tx.stage().join("part").exists());
    drop(tx);
    let tx = DirectoryInstall::resume(&target, "model-id", None, "revision-two").unwrap();
    assert!(!tx.stage().join("part").exists());
    fs::write(tx.stage().join(RECEIPT_FILE), "forged").unwrap();
    assert!(tx
        .activate(vec![source()], |_| Ok(()))
        .unwrap_err()
        .contains("receipt"));
    assert!(target.join("working").exists());
}

#[cfg(unix)]
#[test]
fn linked_import_replacement_retains_external_source_and_rejects_payload_links() {
    use std::os::unix::fs::symlink;
    let root = tempfile::tempdir().unwrap();
    let outside = root.path().join("outside");
    fs::create_dir(&outside).unwrap();
    fs::write(outside.join("safe"), "safe").unwrap();
    symlink(&outside, root.path().join("model")).unwrap();
    let tx = prepared(&root.path().join("model"));
    tx.activate(vec![source()], |_| Ok(())).unwrap();
    assert!(root.path().join("model/config.json").exists());
    assert_eq!(fs::read(outside.join("safe")).unwrap(), b"safe");
    let target = root.path().join("other");
    let tx = DirectoryInstall::begin(&target, "other", None).unwrap();
    symlink(&outside, tx.stage().join("escape")).unwrap();
    assert!(tx.activate(vec![source()], |_| Ok(())).is_err());
    assert_eq!(fs::read(outside.join("safe")).unwrap(), b"safe");
}

#[test]
fn publisher_validation_checks_full_digest_size_and_git_blob_framing() {
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join("artifact");
    fs::write(&path, b"{}\n").unwrap();
    let mut source = VerifiedSource::new(
        "https://publisher.test/file".into(),
        hex::encode(Sha256::digest(b"{}\n")),
        3,
    )
    .unwrap();
    verify_file(&path, &source, None).unwrap();
    fs::write(&path, b"bad").unwrap();
    assert!(verify_file(&path, &source, None).is_err());
    fs::write(&path, b"{}\n").unwrap();
    source.bytes = 4;
    assert!(verify_file(&path, &source, None).is_err());
    source.bytes = 3;
    source.digest = PublisherDigest::GitBlobSha1(hex::encode(sha1::Sha1::digest(b"blob 3\0{}\n")));
    verify_file(&path, &source, None).unwrap();
    assert!(VerifiedSource::new(
        "https://user:secret@publisher.test".into(),
        "a".repeat(64),
        3
    )
    .is_err());
}

#[test]
fn executable_preparation_rejects_empty_or_external_files_before_activation() {
    let fixture = tempfile::tempdir().unwrap();
    let target = prior(fixture.path());
    let tx = prepared(&target);
    let empty = tx.stage().join("empty");
    fs::write(&empty, b"").unwrap();
    assert!(prepare_executable(tx.stage(), &empty).is_err());
    let outside = fixture.path().join("outside");
    fs::write(&outside, b"private").unwrap();
    assert!(prepare_executable(tx.stage(), &outside).is_err());
    let executable = tx.stage().join("binary");
    fs::write(&executable, b"runtime").unwrap();
    prepare_executable(tx.stage(), &executable).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let alias = tx.stage().join("external-alias");
        symlink(&outside, &alias).unwrap();
        assert!(prepare_executable(tx.stage(), &alias).is_err());
        assert_eq!(
            fs::metadata(executable).unwrap().permissions().mode() & 0o111,
            0o111
        );
    }
    assert_eq!(fs::read(target.join("working")).unwrap(), b"prior");
}

#[test]
fn verified_precommit_admission_cancels_or_fails_without_committing_and_deletion_uses_the_same_owner(
) {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    struct Guard {
        commits: std::sync::Arc<AtomicUsize>,
    }
    impl super::ActivationGuard for Guard {
        fn committed(&mut self) {
            self.commits.fetch_add(1, Ordering::SeqCst);
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let target = temp.path().join("model");
    let commits = std::sync::Arc::new(AtomicUsize::new(0));
    let old = DirectoryInstall::begin(&target, "test", None).unwrap();
    std::fs::write(old.stage().join("weights"), b"old").unwrap();
    let provenance =
        VerifiedSource::new("https://publisher.test/weights".into(), "a".repeat(64), 3).unwrap();
    old.activate(vec![provenance.clone()], |_| Ok(())).unwrap();
    let prior = read_receipt(&target).unwrap().generation;
    let flag = std::sync::Arc::new(AtomicBool::new(false));
    let next = DirectoryInstall::begin(&target, "test", Some(flag.clone())).unwrap();
    std::fs::write(next.stage().join("weights"), b"new").unwrap();
    let count = commits.clone();
    assert!(next
        .activate_guarded(
            vec![provenance],
            |root| {
                assert_eq!(std::fs::read(root.join("weights")).unwrap(), b"new");
                Ok(())
            },
            || {
                flag.store(true, Ordering::Release);
                Ok(Guard { commits: count })
            }
        )
        .is_err());
    assert_eq!(commits.load(Ordering::SeqCst), 0);
    assert_eq!(read_receipt(&target).unwrap().generation, prior);
    let count = commits.clone();
    DirectoryInstall::begin(&target, "test", None)
        .unwrap()
        .remove_active(|| Ok(Guard { commits: count }))
        .unwrap();
    assert!(!target.exists());
    assert_eq!(commits.load(Ordering::SeqCst), 1);
}

#[cfg(unix)]
#[test]
fn retired_install_reservation_is_not_extended_by_an_unrelated_descriptor_copy() {
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("pack");
    let writer = DirectoryInstall::begin(&target, "fixture", None).unwrap();
    // An unrelated process fork can briefly duplicate this description before
    // close-on-exec runs. It must not become an owner of our completed mutation.
    let inherited = writer._lock.file.try_clone().unwrap();
    assert!(DirectoryInstall::begin(&target, "fixture", None).is_err());
    drop(writer);
    assert!(DirectoryInstall::begin(&target, "fixture", None).is_ok());
    drop(inherited);
    let writer = reserve_existing_destination(&target).unwrap();
    let inherited = writer.file.try_clone().unwrap();
    assert!(DirectoryInstall::begin(&target, "fixture", None).is_err());
    drop(writer);
    assert!(DirectoryInstall::begin(&target, "fixture", None).is_ok());
    drop(inherited);
}
