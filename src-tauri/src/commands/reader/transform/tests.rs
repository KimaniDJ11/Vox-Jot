use super::*;

#[tokio::test]
async fn cancelled_transform_never_dispatches_or_publishes_a_late_result() {
    let flag = Arc::new(AtomicBool::new(true));
    assert!(until_cancelled(flag, async {
        panic!("cancelled work dispatched");
        #[allow(unreachable_code)]
        Ok(())
    })
    .await
    .is_err());
    let flag = Arc::new(AtomicBool::new(false));
    let stopped = flag.clone();
    assert!(until_cancelled(flag, async move {
        stopped.store(true, Ordering::Release);
        Ok("late output")
    })
    .await
    .is_err());
}

#[tokio::test]
async fn cancelled_provider_future_drops_but_does_not_cancel_an_unrelated_request() {
    struct DropMark(Arc<AtomicBool>);
    impl Drop for DropMark {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Release);
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    let dropped = Arc::new(AtomicBool::new(false));
    let mark = DropMark(dropped.clone());
    let (started, observed) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(until_cancelled(flag.clone(), async move {
        let _mark = mark;
        started.send(()).unwrap();
        std::future::pending::<Result<(), String>>().await
    }));
    observed.await.unwrap();
    flag.store(true, Ordering::Release);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(dropped.load(Ordering::Acquire));
    assert_eq!(
        until_cancelled(Arc::new(AtomicBool::new(false)), async { Ok("fresh") })
            .await
            .unwrap(),
        "fresh"
    );
}

#[test]
fn all_transform_tasks_have_distinct_preserved_prompts_and_unknown_tasks_fail() {
    let prompts: Vec<_> = ["summarize", "cleanup", "notes", "action_items"]
        .into_iter()
        .map(|task| reader_transform_prompts(task).unwrap())
        .collect();
    for (n, prompt) in prompts.iter().enumerate() {
        assert!(prompts[..n].iter().all(|old| old != prompt));
    }
    assert!(reader_transform_prompts("unknown").is_err());
}

#[tokio::test]
async fn cancelled_blocking_transform_keeps_its_resource_until_the_actual_worker_returns() {
    let flag = Arc::new(AtomicBool::new(false));
    let retained = Arc::new(());
    let weak = Arc::downgrade(&retained);
    let (started, observed) = tokio::sync::oneshot::channel();
    let (release, hold) = std::sync::mpsc::channel();
    let task = tokio::spawn(blocking_transform(
        flag.clone(),
        Some(retained),
        move || {
            started.send(()).unwrap();
            hold.recv_timeout(std::time::Duration::from_secs(3))
                .unwrap();
            Ok("late native output".into())
        },
    ));
    observed.await.unwrap();
    flag.store(true, Ordering::Release);
    assert!(
        tokio::time::timeout(std::time::Duration::from_secs(1), task)
            .await
            .unwrap()
            .unwrap()
            .is_err()
    );
    assert!(
        weak.upgrade().is_some(),
        "response cancellation is not actual drain"
    );
    release.send(()).unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while weak.upgrade().is_some() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn pre_cancelled_native_transform_never_starts_a_blocking_worker() {
    assert!(
        blocking_transform(Arc::new(AtomicBool::new(true)), None, || panic!(
            "cancelled work ran"
        ))
        .await
        .is_err()
    );
}
