use super::*;

#[test]
fn closing_a_reservation_fences_late_admission_without_tombstones() {
    let owner = ReaderVisits::default();
    let old = owner.reserve("main").unwrap();
    owner.close_visit("other", &old);
    let opening = owner.admit_open("main", &old).unwrap();
    assert!(owner.admit_open("other", &old).is_err());
    assert!(owner.admit_open("main", &old).is_err());
    owner.close_visit("main", &old);
    assert!(opening.cancelled.load(Ordering::Acquire));
    assert!(opening.publish("old-handle".into()).is_err());
    assert!(owner.admit_open("main", &old).is_err());
    let next = owner.reserve("main").unwrap();
    let current = owner.admit_open("main", &next).unwrap();
    drop(opening);
    owner.close_visit("main", &old);
    assert!(!current.cancelled.load(Ordering::Acquire));
    current.publish("new-handle".into()).unwrap();
    drop(current);
    assert_eq!(owner.state.load().visits[&next].document, "new-handle");
    assert!(owner.admit_open("main", &next).is_err());
}

#[test]
fn dropped_open_waiter_cancels_actual_work_and_releases_only_its_slot() {
    let owner = ReaderVisits::default();
    let a = owner.reserve("main").unwrap();
    let b = owner.reserve("main").unwrap();
    let a = owner.admit_open("main", &a).unwrap();
    let work = a.cancelled.clone();
    let b = owner.admit_open("main", &b).unwrap();
    drop(a);
    assert!(work.load(Ordering::Acquire));
    assert_eq!(owner.state.load().visits.len(), 1);
    assert!(!b.cancelled.load(Ordering::Acquire));
    drop(b);
    assert!(owner.state.load().visits.is_empty());
}

#[test]
fn reload_and_shutdown_reach_pending_setup_and_reserved_late_invocations() {
    let owner = ReaderVisits::default();
    let a = owner.reserve("main").unwrap();
    let reserved = owner.reserve("main").unwrap();
    let other = owner.reserve("other").unwrap();
    let a = owner.admit_open("main", &a).unwrap();
    let b = owner.admit_open("other", &other).unwrap();
    owner.end_window("main");
    assert!(a.cancelled.load(Ordering::Acquire));
    assert!(owner.admit_open("main", &reserved).is_err());
    assert!(a.publish("late".into()).is_err());
    assert!(!b.cancelled.load(Ordering::Acquire));
    let current = owner.reserve("main").unwrap();
    let current = owner.admit_open("main", &current).unwrap();
    drop(a);
    assert!(!current.cancelled.load(Ordering::Acquire));
    owner.close();
    assert!(current.cancelled.load(Ordering::Acquire));
    assert!(b.cancelled.load(Ordering::Acquire));
    assert!(owner.reserve("main").is_err());
    assert!(owner.state.load().visits.is_empty());
}

#[test]
fn reservations_share_existing_bounds_and_release_for_retry() {
    let owner = ReaderVisits::default();
    let mut ids = Vec::new();
    for window in ["one", "two", "three", "four"] {
        for _ in 0..MAX_WINDOW_VISITS {
            ids.push((window, owner.reserve(window).unwrap()));
        }
        assert!(owner.reserve(window).is_err());
    }
    assert!(owner.reserve("five").is_err());
    owner.close_visit(ids[0].0, &ids[0].1);
    let retry = owner.reserve("one").unwrap();
    let opening = owner.admit_open("one", &retry).unwrap();
    opening.cancelled.store(true, Ordering::Release);
    assert!(opening.publish("never".into()).is_err());
    drop(opening);
    owner.reserve("five").unwrap();
}

#[test]
fn concurrent_duplicate_delivery_admits_exactly_one_opening() {
    let owner = ReaderVisits::default();
    let id = owner.reserve("main").unwrap();
    let barrier = std::sync::Barrier::new(8);
    std::thread::scope(|scope| {
        let jobs: Vec<_> = (0..8)
            .map(|_| {
                let (owner, id, barrier) = (&owner, &id, &barrier);
                scope.spawn(move || {
                    barrier.wait();
                    owner.admit_open("main", id)
                })
            })
            .collect();
        let results: Vec<_> = jobs.into_iter().map(|j| j.join().unwrap()).collect();
        assert_eq!(results.iter().filter(|r| r.is_ok()).count(), 1);
        let opening = results.into_iter().find_map(Result::ok).unwrap();
        opening.publish("current".into()).unwrap();
    });
    assert_eq!(owner.state.load().visits[&id].document, "current");
}

#[tokio::test]
async fn cancelled_repository_admission_cannot_supersede_an_independent_read() {
    let root = tempfile::tempdir().unwrap();
    let repository = Repository::new(root.path().join("unopened"));
    let direct = repository.admit_read("abc").await.unwrap();
    let cancelled = Arc::new(AtomicBool::new(true));
    assert!(repository
        .admit_read_with_flag("abc", cancelled)
        .await
        .is_err());
    direct.check().unwrap();
    assert!(!root.path().join("unopened").exists());
}
