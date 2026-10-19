use super::*;

#[tokio::test]
async fn constructs_non_send_control_futures_on_the_worker_and_keeps_async_io_live() {
    let caller = std::thread::current().id();
    let value = run_background("control-fixture", move || async move {
        assert_ne!(std::thread::current().id(), caller);
        let local = std::rc::Rc::new(42);
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
        Ok(*local)
    })
    .await
    .unwrap();
    assert_eq!(value, 42);
}

#[tokio::test]
async fn propagates_control_errors_and_reports_panics_as_retryable_failures() {
    assert_eq!(
        run_background("error-fixture", || async {
            Err::<(), _>("control failed".into())
        })
        .await
        .unwrap_err(),
        "control failed"
    );
    assert!(
        run_background::<(), _, _>("panic-fixture", || async { panic!("fixture panic") })
            .await
            .is_err()
    );
    assert_eq!(
        run_background("retry-fixture", || async { Ok(7) })
            .await
            .unwrap(),
        7
    );
}
