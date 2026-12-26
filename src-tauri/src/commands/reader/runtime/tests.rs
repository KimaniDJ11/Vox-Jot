use super::*;
use std::{fs, sync::atomic::AtomicUsize, thread};
use tempfile::tempdir;

struct Fixture {
    version: usize,
    builds: AtomicUsize,
    active: AtomicUsize,
    max: AtomicUsize,
    hold: [AtomicBool; 2],
    entered: [AtomicBool; 2],
    saw_cancel: AtomicBool,
    delay_drain: AtomicBool,
    fail: [AtomicBool; 2],
    fail_validation: AtomicBool,
    cancel_at_validation: Mutex<Option<Arc<AtomicBool>>>,
    #[cfg(unix)]
    fail_activation: AtomicBool,
}
impl Fixture {
    fn new(version: usize) -> Arc<Self> {
        Arc::new(Self {
            version,
            builds: 0.into(),
            active: 0.into(),
            max: 0.into(),
            hold: Default::default(),
            entered: Default::default(),
            saw_cancel: false.into(),
            delay_drain: false.into(),
            fail: Default::default(),
            fail_validation: false.into(),
            cancel_at_validation: Mutex::new(None),
            #[cfg(unix)]
            fail_activation: false.into(),
        })
    }
}
struct Active<'a>(&'a AtomicUsize);
impl Drop for Active<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}
impl Builder for Fixture {
    fn descriptor(&self, profile: Profile) -> Result<serde_json::Value, String> {
        Ok(serde_json::json!({"fixture":true,"version":self.version,"profile":profile}))
    }
    fn build(
        &self,
        root: &Path,
        profile: Profile,
        flag: &Arc<AtomicBool>,
        _: &Arc<fs::File>,
    ) -> Result<PathBuf, String> {
        self.builds.fetch_add(1, Ordering::AcqRel);
        let count = self.active.fetch_add(1, Ordering::AcqRel) + 1;
        self.max.fetch_max(count, Ordering::AcqRel);
        let _active = Active(&self.active);
        self.entered[profile.index()].store(true, Ordering::Release);
        while self.hold[profile.index()].load(Ordering::Acquire) {
            if flag.load(Ordering::Acquire) {
                self.saw_cancel.store(true, Ordering::Release);
                if !self.delay_drain.load(Ordering::Acquire) {
                    check(flag)?;
                }
            }
            thread::sleep(Duration::from_millis(1));
        }
        check(flag)?;
        fs::write(root.join("partial"), "owned partial output").unwrap();
        if self.fail[profile.index()].load(Ordering::Acquire) {
            return Err("controlled package failure".into());
        }
        let python = root.join(if cfg!(windows) {
            "python.exe"
        } else {
            "python"
        });
        fs::write(&python, "#!/bin/sh\nexec /bin/sh \"$@\"\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&python, fs::Permissions::from_mode(0o700)).unwrap();
        }
        fs::write(root.join("prepare-report.json"), "{\"fixture\":true}").unwrap();
        Ok(python)
    }
    fn validate(
        &self,
        _root: &Path,
        python: &Path,
        _: Profile,
        flag: &Arc<AtomicBool>,
        _: &Arc<fs::File>,
    ) -> Result<(), String> {
        check(flag)?;
        if let Some(cancel) = self.cancel_at_validation.lock().unwrap().as_ref() {
            cancel.store(true, Ordering::Release);
        }
        if self.fail_validation.load(Ordering::Acquire) {
            return Err("controlled missing dependency".into());
        }
        assert!(fs::read_to_string(python).unwrap().contains("/bin/sh"));
        #[cfg(unix)]
        if self.fail_activation.swap(false, Ordering::AcqRel) {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(
                python.ancestors().nth(3).unwrap(),
                fs::Permissions::from_mode(0o500),
            )
            .unwrap();
        }
        Ok(())
    }
}

#[test]
fn cancellation_at_validation_cannot_publish_after_the_last_caller_loses_interest() {
    let root = tempdir().unwrap();
    let initial = Owner::new(root.path().into(), Fixture::new(1));
    let prior = initial.ensure(Profile::Extract, flag()).unwrap();
    let before = pointer(root.path());
    drop(initial);
    let fixture = Fixture::new(2);
    let cancelled = flag();
    *fixture.cancel_at_validation.lock().unwrap() = Some(cancelled.clone());
    let owner = Owner::new(root.path().into(), fixture);
    assert!(owner.ensure(Profile::Extract, cancelled).is_err());
    owner.shutdown(Duration::from_secs(3)).unwrap();
    assert_eq!(before, pointer(root.path()));
    assert!(prior.python().is_file());
}

#[test]
fn changed_preparation_report_is_rejected_and_repaired_on_normal_cold_preparation() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    let owner = Owner::new(root.path().into(), fixture.clone());
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    let old = lease.0.root.clone();
    drop(lease);
    drop(owner);
    fs::write(old.join("prepare-report.json"), "{\"changed\":true}").unwrap();
    let owner = Owner::new(root.path().into(), fixture.clone());
    let repaired = owner.ensure(Profile::Extract, flag()).unwrap();
    assert_ne!(repaired.0.root, old);
    assert_eq!(fixture.builds.load(Ordering::Acquire), 2);
}

mod real;

#[test]
fn independent_owners_share_the_same_filesystem_writer_without_overlapping_installation() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    fixture.hold[0].store(true, Ordering::Release);
    let first = Owner::new(root.path().into(), fixture.clone());
    let second = Owner::new(root.path().into(), fixture.clone());
    let a = start(&first, Profile::Extract, flag());
    wait(|| fixture.entered[0].load(Ordering::Acquire));
    let b = start(&second, Profile::Extract, flag());
    wait(|| interests(&second, Profile::Extract) == 1);
    fixture.hold[0].store(false, Ordering::Release);
    let a = a.join().unwrap().unwrap();
    let b = b.join().unwrap().unwrap();
    assert_eq!(a.python(), b.python());
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    assert_eq!(fixture.max.load(Ordering::Acquire), 1);
}

#[test]
fn cached_missing_and_rejected_documents_do_not_resolve_or_prepare_a_runtime() {
    use crate::commands::reader::{
        read_reader_document_blocking, reader_document_id, Python, Repository,
    };
    let root = tempdir().unwrap();
    let source = root.path().join("book.txt");
    fs::write(&source, "Cached readable document.").unwrap();
    let repository = Repository::new(root.path().join("library"));
    let ticket = repository.begin(&reader_document_id(&source)).unwrap();
    let mut document = read_reader_document_blocking(
        source.to_str().unwrap(),
        None,
        None,
        Some((&repository, &ticket)),
    )
    .unwrap();
    document.extraction_engine = "python-fixture".into();
    repository.save(&ticket, &document).unwrap();
    drop(ticket);
    let attempts = AtomicUsize::new(0);
    for missing in [false, true] {
        if missing {
            fs::remove_file(&source).unwrap();
        }
        let ticket = repository.begin(&document.id).unwrap();
        let cached = read_reader_document_blocking(
            source.to_str().unwrap(),
            Some(Path::new("bundled-script")),
            Some(Python::Unavailable(&attempts)),
            Some((&repository, &ticket)),
        )
        .unwrap();
        assert_eq!(cached.text, document.text);
    }
    let huge = root.path().join("huge.txt");
    fs::File::create(&huge)
        .unwrap()
        .set_len(300 * 1024 * 1024)
        .unwrap();
    assert!(read_reader_document_blocking(
        huge.to_str().unwrap(),
        Some(Path::new("bundled-script")),
        Some(Python::Unavailable(&attempts)),
        None
    )
    .is_err());
    assert_eq!(attempts.load(Ordering::Acquire), 0);
}
fn flag() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}
fn wait(mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(5);
    while !condition() {
        assert!(
            Instant::now() < deadline,
            "Reader preparation fixture did not progress"
        );
        thread::sleep(Duration::from_millis(1));
    }
}
fn start(
    owner: &Arc<Owner>,
    profile: Profile,
    flag: Arc<AtomicBool>,
) -> thread::JoinHandle<Result<Lease, String>> {
    let owner = owner.clone();
    thread::spawn(move || owner.ensure(profile, flag))
}
fn interests(owner: &Owner, profile: Profile) -> usize {
    owner.slots[profile.index()]
        .pending
        .lock()
        .unwrap()
        .as_ref()
        .map_or(0, |job| job.interests())
}
fn pointer(root: &Path) -> Vec<u8> {
    fs::read(root.join("extract/active.json")).unwrap()
}

#[test]
fn construction_closed_admission_and_cached_use_do_no_preparation_io() {
    let root = tempdir().unwrap();
    let path = root.path().join("runtime");
    let fixture = Fixture::new(1);
    let owner = Owner::new(path.clone(), fixture.clone());
    assert!(!path.exists());
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    let python = lease.python().to_path_buf();
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    fs::remove_file(path.join("extract/active.json")).unwrap();
    assert_eq!(
        owner.ensure(Profile::Extract, flag()).unwrap().python(),
        python
    );
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    owner.shutdown(Duration::from_secs(2)).unwrap();
    assert!(owner.ensure(Profile::Extract, flag()).is_err());
    assert!(python.is_file());
    let absent = root.path().join("closed");
    let closed = Owner::new(absent.clone(), Fixture::new(1));
    closed.shutdown(Duration::from_secs(1)).unwrap();
    assert!(!absent.exists());
}

#[test]
fn concurrent_callers_share_one_preparation_and_cancellation_keeps_a_live_peer() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    fixture.hold[0].store(true, Ordering::Release);
    let owner = Owner::new(root.path().join("runtime"), fixture.clone());
    let first = flag();
    let a = start(&owner, Profile::Extract, first.clone());
    wait(|| fixture.entered[0].load(Ordering::Acquire));
    let b = start(&owner, Profile::Extract, flag());
    wait(|| interests(&owner, Profile::Extract) == 2);
    first.store(true, Ordering::Release);
    assert!(a.join().unwrap().is_err());
    assert!(!fixture.saw_cancel.load(Ordering::Acquire));
    assert_eq!(fixture.active.load(Ordering::Acquire), 1);
    fixture.hold[0].store(false, Ordering::Release);
    assert!(b.join().unwrap().is_ok());
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
}

#[test]
fn cancelled_job_cannot_revive_or_overlap_a_retry_before_actual_drain() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    fixture.hold[0].store(true, Ordering::Release);
    fixture.delay_drain.store(true, Ordering::Release);
    let owner = Owner::new(root.path().join("runtime"), fixture.clone());
    let first = flag();
    let a = start(&owner, Profile::Extract, first.clone());
    wait(|| fixture.entered[0].load(Ordering::Acquire));
    first.store(true, Ordering::Release);
    assert!(a.join().unwrap().is_err());
    wait(|| fixture.saw_cancel.load(Ordering::Acquire));
    let b = start(&owner, Profile::Extract, flag());
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    assert_eq!(fixture.active.load(Ordering::Acquire), 1);
    fixture.hold[0].store(false, Ordering::Release);
    assert!(b.join().unwrap().is_ok());
    assert_eq!(fixture.builds.load(Ordering::Acquire), 2);
    assert_eq!(fixture.max.load(Ordering::Acquire), 1);
}

#[test]
fn a_new_waiter_cannot_revive_cancelled_interest_before_the_prior_waiter_polls() {
    let job = Job::new();
    let first = flag();
    let original = job.subscribe(first.clone()).unwrap().unwrap();
    first.store(true, Ordering::Release);
    // The old subscription is still alive and has not called wait or Drop.
    // A new caller must observe cancellation intent rather than adopt that job.
    assert!(job.subscribe(flag()).unwrap().is_none());
    assert!(job.cancelled.load(Ordering::Acquire));
    drop(original);
}

#[test]
fn profiles_prepare_independently_and_attach_failures_to_their_own_job() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    fixture.hold[0].store(true, Ordering::Release);
    fixture.fail[0].store(true, Ordering::Release);
    let owner = Owner::new(root.path().join("runtime"), fixture.clone());
    let extraction = start(&owner, Profile::Extract, flag());
    wait(|| fixture.entered[0].load(Ordering::Acquire));
    let alignment = owner.ensure(Profile::Align, flag()).unwrap();
    assert!(alignment.python().is_file());
    assert_eq!(fixture.max.load(Ordering::Acquire), 2);
    fixture.hold[0].store(false, Ordering::Release);
    assert!(extraction.join().unwrap().is_err());
    fixture.fail[0].store(false, Ordering::Release);
    assert!(owner.ensure(Profile::Extract, flag()).is_ok());
    assert_eq!(
        owner.ensure(Profile::Align, flag()).unwrap().python(),
        alignment.python()
    );
}

#[test]
fn restart_validates_and_reuses_the_same_stable_generation_without_reinstalling() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    let owner = Owner::new(root.path().into(), fixture.clone());
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    let python = lease.python().to_path_buf();
    let before = pointer(root.path());
    drop(lease);
    drop(owner);
    let restarted = Owner::new(root.path().into(), fixture.clone());
    assert_eq!(
        restarted.ensure(Profile::Extract, flag()).unwrap().python(),
        python
    );
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    assert_eq!(before, pointer(root.path()));
}

#[test]
fn failed_or_invalid_replacement_retains_prior_pointer_and_working_generation() {
    for validation in [false, true] {
        let root = tempdir().unwrap();
        let first = Owner::new(root.path().into(), Fixture::new(1));
        let prior = first.ensure(Profile::Extract, flag()).unwrap();
        let before = pointer(root.path());
        drop(first);
        let fixture = Fixture::new(2);
        if validation {
            fixture.fail_validation.store(true, Ordering::Release);
        } else {
            fixture.fail[0].store(true, Ordering::Release);
        }
        let owner = Owner::new(root.path().into(), fixture.clone());
        assert!(owner.ensure(Profile::Extract, flag()).is_err());
        assert_eq!(before, pointer(root.path()));
        assert!(prior.python().is_file());
        fixture.fail[0].store(false, Ordering::Release);
        fixture.fail_validation.store(false, Ordering::Release);
        let next = owner.ensure(Profile::Extract, flag()).unwrap();
        assert_ne!(next.python(), prior.python());
        assert!(prior.python().is_file());
    }
}

#[test]
fn shutdown_timeout_preserves_actual_preparation_until_drain_and_never_reopens_admission() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    fixture.hold[0].store(true, Ordering::Release);
    fixture.delay_drain.store(true, Ordering::Release);
    let owner = Owner::new(root.path().into(), fixture.clone());
    let caller = start(&owner, Profile::Extract, flag());
    wait(|| fixture.entered[0].load(Ordering::Acquire));
    assert!(owner
        .shutdown(Duration::from_millis(20))
        .unwrap_err()
        .contains("still stopping"));
    assert!(owner.ensure(Profile::Align, flag()).is_err());
    assert_eq!(fixture.active.load(Ordering::Acquire), 1);
    fixture.hold[0].store(false, Ordering::Release);
    assert!(caller.join().unwrap().is_err());
    owner.shutdown(Duration::from_secs(2)).unwrap();
    assert_eq!(fixture.active.load(Ordering::Acquire), 0);
}

#[test]
fn malformed_activation_recovers_only_a_valid_completed_generation() {
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    let owner = Owner::new(root.path().into(), fixture.clone());
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    let python = lease.python().to_path_buf();
    drop(lease);
    drop(owner);
    fs::write(
        root.path().join("extract/active.json"),
        "interrupted or corrupted metadata",
    )
    .unwrap();
    let half = root
        .path()
        .join("extract/generations")
        .join(uuid::Uuid::new_v4().to_string());
    fs::create_dir(&half).unwrap();
    fs::write(half.join("receipt.json"), "{}").unwrap();
    let owner = Owner::new(root.path().into(), fixture.clone());
    assert_eq!(
        owner.ensure(Profile::Extract, flag()).unwrap().python(),
        python
    );
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
    assert!(!half.exists());
}

#[cfg(unix)]
#[test]
fn failed_activation_retries_validated_candidate_without_rebuilding_packages() {
    use std::os::unix::fs::PermissionsExt;
    let root = tempdir().unwrap();
    let first = Owner::new(root.path().into(), Fixture::new(1));
    let prior = first.ensure(Profile::Extract, flag()).unwrap();
    let before = pointer(root.path());
    drop(first);
    let fixture = Fixture::new(2);
    fixture.fail_activation.store(true, Ordering::Release);
    let owner = Owner::new(root.path().into(), fixture.clone());
    assert!(owner.ensure(Profile::Extract, flag()).is_err());
    assert_eq!(before, pointer(root.path()));
    assert!(prior.python().is_file());
    fs::set_permissions(
        root.path().join("extract"),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert!(owner.ensure(Profile::Extract, flag()).is_ok());
    assert_eq!(fixture.builds.load(Ordering::Acquire), 1);
}

#[cfg(unix)]
#[test]
fn linked_roots_and_receipts_block_without_following_or_replacing_external_data() {
    use std::os::unix::fs::symlink;
    let root = tempdir().unwrap();
    let outside = tempdir().unwrap();
    let target = root.path().join("runtime");
    symlink(outside.path(), &target).unwrap();
    let owner = Owner::new(target, Fixture::new(1));
    assert!(owner.ensure(Profile::Extract, flag()).is_err());
    assert!(fs::read_dir(outside.path()).unwrap().next().is_none());
    let root = tempdir().unwrap();
    let fixture = Fixture::new(1);
    let owner = Owner::new(root.path().into(), fixture.clone());
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    drop(lease);
    drop(owner);
    let activation = root.path().join("extract/active.json");
    fs::remove_file(&activation).unwrap();
    let external = outside.path().join("private.json");
    fs::write(&external, "keep").unwrap();
    symlink(&external, &activation).unwrap();
    let owner = Owner::new(root.path().into(), fixture);
    assert!(owner.ensure(Profile::Extract, flag()).is_err());
    assert_eq!(fs::read_to_string(external).unwrap(), "keep");
}

#[cfg(unix)]
#[test]
fn actual_child_inherits_generation_claim_after_parent_lease_disappears() {
    let root = tempdir().unwrap();
    let owner = Owner::new(root.path().into(), Fixture::new(1));
    let lease = owner.ensure(Profile::Extract, flag()).unwrap();
    let old = lease.0.root.clone();
    let marker = root.path().join("running");
    let mut child = lease
        .command()
        .args([
            "-c",
            &format!("echo $$ > '{}'; exec sleep 60", marker.display()),
        ])
        .spawn()
        .unwrap();
    wait(|| marker.exists());
    drop(lease);
    drop(owner);
    for version in [2, 3] {
        let owner = Owner::new(root.path().into(), Fixture::new(version));
        owner.ensure(Profile::Extract, flag()).unwrap();
    }
    assert!(
        old.join("python").is_file(),
        "cleanup ignored inherited actual-child claim"
    );
    child.kill().unwrap();
    child.wait().unwrap();
    let owner = Owner::new(root.path().into(), Fixture::new(4));
    owner.ensure(Profile::Extract, flag()).unwrap();
    assert!(!old.exists());
}
