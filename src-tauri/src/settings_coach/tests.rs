use super::*;
use std::sync::atomic::{AtomicBool, Ordering};

fn message(role: &'static str, content: &str) -> Message {
    Message {
        role,
        content: content.into(),
    }
}
async fn ask(
    coach: &SettingsCoach,
    id: &str,
    question: &str,
    answer: &str,
) -> Result<SettingsCoachReply, String> {
    coach
        .exchange("main", id, question.into(), &[], |_, _| async {
            Ok(answer.into())
        })
        .await
}

#[tokio::test]
async fn complete_exchanges_only_and_current_question_once_with_retry() {
    let coach = SettingsCoach::default();
    let id = coach.open("main").unwrap();
    assert!(coach
        .exchange("main", &id, "failed question".into(), &[], |_, _| async {
            Err("offline".into())
        })
        .await
        .is_err());
    ask(&coach, &id, "first question", "first answer")
        .await
        .unwrap();
    coach
        .exchange(
            "main",
            &id,
            "next question".into(),
            &[],
            |messages, _| async move {
                assert_eq!(
                    &messages[1..],
                    &[
                        message("user", "first question"),
                        message("assistant", "first answer"),
                        message("user", "next question")
                    ]
                );
                Ok("next answer".into())
            },
        )
        .await
        .unwrap();
    let state = coach.state.lock().unwrap();
    assert_eq!(state.sessions[&id].messages.len(), 4);
    assert!(state.sessions[&id].active.is_none());
}

#[tokio::test]
async fn close_cancels_a_stalled_request_without_waiting_for_a_provider() {
    let coach = Arc::new(SettingsCoach::default());
    let id = coach.open("main").unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let request = {
        let coach = coach.clone();
        let id = id.clone();
        tokio::spawn(async move {
            coach
                .exchange("main", &id, "question".into(), &[], |_, _| async {
                    entered.send(()).unwrap();
                    std::future::pending().await
                })
                .await
        })
    };
    started.await.unwrap();
    let begin = Instant::now();
    coach.close("main", &id);
    let result = tokio::time::timeout(Duration::from_millis(100), request)
        .await
        .unwrap()
        .unwrap();
    assert!(result.unwrap_err().contains("cancelled"));
    assert!(begin.elapsed() < Duration::from_millis(100));
    assert!(coach.state.lock().unwrap().sessions.is_empty());
    let next = coach.open("main").unwrap();
    ask(&coach, &next, "new", "new answer").await.unwrap();
}

#[tokio::test]
async fn duplicate_admission_and_aborted_waiter_do_not_poison_or_serialize_other_views() {
    let coach = Arc::new(SettingsCoach::default());
    let id = coach.open("main").unwrap();
    let (entered, started) = tokio::sync::oneshot::channel();
    let request = {
        let coach = coach.clone();
        let id = id.clone();
        tokio::spawn(async move {
            coach
                .exchange("main", &id, "pending".into(), &[], |_, _| async {
                    let _ = entered.send(());
                    std::future::pending().await
                })
                .await
        })
    };
    started.await.unwrap();
    assert!(ask(&coach, &id, "duplicate", "wrong")
        .await
        .unwrap_err()
        .contains("already"));
    let second = coach.open("main").unwrap();
    ask(&coach, &second, "independent", "answer").await.unwrap();
    request.abort();
    assert!(request.await.unwrap_err().is_cancelled());
    ask(&coach, &id, "retry", "only complete answer")
        .await
        .unwrap();
    let state = coach.state.lock().unwrap();
    assert_eq!(state.sessions[&id].messages.len(), 2);
    assert_eq!(state.sessions[&id].messages[0].content, "retry");
}

#[tokio::test]
async fn history_is_bounded_by_complete_pairs_bytes_and_session_count() {
    let coach = SettingsCoach::default();
    let id = coach.open("main").unwrap();
    for i in 0..50 {
        ask(&coach, &id, &format!("question {i}"), "answer")
            .await
            .unwrap();
    }
    {
        let state = coach.state.lock().unwrap();
        let messages = &state.sessions[&id].messages;
        assert_eq!(messages.len(), MAX_MESSAGES);
        assert_eq!(messages[0].content, "question 40");
    }
    for _ in 0..12 {
        ask(&coach, &id, &"q".repeat(8000), &"a".repeat(8000))
            .await
            .unwrap();
    }
    {
        let state = coach.state.lock().unwrap();
        let messages = &state.sessions[&id].messages;
        assert_eq!(messages.len(), 4);
        assert!(messages.iter().map(|m| m.content.len()).sum::<usize>() <= MAX_HISTORY_BYTES);
        assert_eq!(messages[0].role, "user");
        assert_eq!(messages[1].role, "assistant");
    }
    assert!(
        ask(&coach, &id, &"q".repeat(MAX_QUESTION_BYTES + 1), "never")
            .await
            .is_err()
    );
    assert!(ask(&coach, &id, " ", "never").await.is_err());
    for _ in 1..MAX_SESSIONS {
        coach.open("main").unwrap();
    }
    assert!(coach.open("main").is_err());
    coach.close("main", &id);
    assert!(coach.open("main").is_ok());
    coach.shutdown_and_drain(Duration::ZERO).unwrap();
    assert!(coach.open("main").is_err());
}

#[test]
fn settings_actions_are_catalog_valid_deduplicated_and_never_marker_only_answers() {
    let catalog = catalog::catalog(&settings::get_default_settings());
    let reply = parse_reply(
        "Open shortcuts. [[SETTING:shortcuts]] [[SETTING:shortcuts]] [[SETTING:invented]]",
        &catalog,
    )
    .unwrap();
    assert_eq!(reply.answer, "Open shortcuts.");
    assert_eq!(reply.actions.len(), 1);
    assert_eq!(reply.actions[0].section_id, "shortcuts");
    assert!(parse_reply("[[SETTING:shortcuts]]", &catalog).is_err());
    // Each advertised destination exists in the application's actual sections.
    let app = include_str!("../../../src/App.tsx");
    for entry in catalog {
        assert!(
            app.contains(&format!("\"{}\"", entry.setting_section)),
            "{}",
            entry.setting_section
        );
    }
}

#[tokio::test]
async fn cancelled_native_work_keeps_occupancy_through_actual_drain_and_quit_is_retryable() {
    let coach = Arc::new(SettingsCoach::default());
    let id = coach.open("main").unwrap();
    let (started, entered) = tokio::sync::oneshot::channel();
    let (finish, released) = std::sync::mpsc::channel();
    let drained = Arc::new(AtomicBool::new(false));
    let request = {
        let coach = coach.clone();
        let id = id.clone();
        let drained = drained.clone();
        tokio::spawn(async move {
            coach
                .exchange("main", &id, "native question".into(), &[], |_, token| {
                    coach.native_answer(token, move || {
                        let _ = started.send(());
                        let _ = released.recv_timeout(Duration::from_secs(5));
                        drained.store(true, Ordering::Release);
                        Ok("late answer".into())
                    })
                })
                .await
        })
    };
    entered.await.unwrap();
    coach.close("main", &id);
    assert!(tokio::time::timeout(Duration::from_millis(100), request)
        .await
        .unwrap()
        .unwrap()
        .is_err());
    let other = coach.open("main").unwrap();
    ask(&coach, &other, "http stays independent", "ok")
        .await
        .unwrap();
    assert!(coach
        .native_answer(Arc::new(Cancellation::default()), || Ok("wrong".into()))
        .await
        .unwrap_err()
        .contains("still answering"));
    assert!(coach.shutdown_and_drain(Duration::from_millis(5)).is_err());
    assert!(!drained.load(Ordering::Acquire));
    finish.send(()).unwrap();
    let cloned = coach.clone();
    tokio::task::spawn_blocking(move || cloned.shutdown_and_drain(Duration::from_secs(1)))
        .await
        .unwrap()
        .unwrap();
    assert!(drained.load(Ordering::Acquire));
    assert!(coach.open("main").is_err());
}

#[tokio::test]
async fn native_failure_and_panic_release_only_their_native_slot() {
    let coach = SettingsCoach::default();
    assert!(coach
        .native_answer(Arc::new(Cancellation::default()), || Err(
            "unavailable".into()
        ))
        .await
        .is_err());
    assert!(coach
        .native_answer(Arc::new(Cancellation::default()), || panic!(
            "fixture native worker panic"
        ))
        .await
        .is_err());
    assert_eq!(
        coach
            .native_answer(Arc::new(Cancellation::default()), || Ok("retry".into()))
            .await
            .unwrap(),
        "retry"
    );
}

#[tokio::test]
async fn native_window_reload_closes_only_that_windows_views_and_blocks_cross_window_access() {
    let coach = SettingsCoach::default();
    let main = coach.open("main").unwrap();
    let detail = coach.open("detail-view").unwrap();
    assert!(coach
        .exchange(
            "detail-view",
            &main,
            "cross-window".into(),
            &[],
            |_, _| async { panic!("foreign view queried") }
        )
        .await
        .is_err());
    coach.close("detail-view", &main);
    ask(&coach, &main, "own window", "answer").await.unwrap();
    coach.end_window("main");
    assert!(ask(&coach, &main, "closed window", "wrong").await.is_err());
    coach
        .exchange(
            "detail-view",
            &detail,
            "remaining view".into(),
            &[],
            |_, _| async { Ok("answer".into()) },
        )
        .await
        .unwrap();
    assert_eq!(coach.state.lock().unwrap().sessions.len(), 1);
}
