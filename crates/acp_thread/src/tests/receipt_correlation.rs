use super::*;

#[gpui::test]
async fn test_receipt_and_echo_correlate_by_id_without_owning_history_or_activity(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    let stopped = Rc::new(RefCell::new(Vec::new()));
    let legacy_errors = Rc::new(RefCell::new(0));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let stopped = stopped.clone();
            let legacy_errors = legacy_errors.clone();
            move |_, event, _| match event {
                AcpThreadEvent::Stopped {
                    activity_generation,
                    stop_reason,
                    ..
                } => {
                    stopped
                        .borrow_mut()
                        .push((*activity_generation, stop_reason.clone()));
                }
                AcpThreadEvent::Refusal | AcpThreadEvent::Error => {
                    *legacy_errors.borrow_mut() += 1;
                }
                _ => {}
            }
        })
    });

    let first_sender = connection.defer_next_receipt_response();
    let outgoing = vec![
        "outgoing".into(),
        acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future",
            AcpIndexMap::from([
                ("payload".into(), json!({"nested": [null, true]})),
                ("_meta".into(), json!({"origin": "outgoing"})),
            ]),
        )),
    ];
    let first = thread.update(cx, |thread, cx| thread.send(outgoing.clone(), cx));
    assert_eq!(connection.take_receipt_prompt().as_ref(), Some(&outgoing));
    let first_id = first.id;
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.latest_submission_id(), Some(first_id));
        assert!(matches!(
            thread.submission(first_id).expect("first").state,
            SubmissionState::Pending
        ));
        assert_eq!(
            thread.submission(first_id).expect("first").content.as_ref(),
            outgoing.as_slice()
        );
        assert!(thread.entries().is_empty());
        assert!(thread.has_unsettled_submissions());
        assert!(!thread.is_idle_for_retention());
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        assert_eq!(thread.activity_generation(), 0);
    });
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("first-id").content(vec!["normalized".into()]),
                cx,
            )
            .expect("echo before receipt");
    });
    let receipt_meta = acp_v2::Meta::from_iter([("receipt".into(), json!("opaque"))]);
    first_sender
        .send(Ok(
            acp_v2::PromptResponse::new("first-id").meta(receipt_meta.clone())
        ))
        .expect("first receipt receiver");
    assert!(matches!(
        first.await.expect("first response"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.read_with(cx, |thread, cx| {
            let (identity, content, meta) = only_keyed_message(thread);
            assert_eq!(*identity, MessageIdentity::Keyed("first-id".into()));
            assert_eq!(content.to_markdown(cx), "normalized");
            assert_ne!(meta.as_ref(), Some(&receipt_meta));
            assert!(matches!(
                &thread.submission(first_id).expect("first").state,
                SubmissionState::Accepted { receipt, echoed: true }
                    if receipt.message_id == "first-id".into() && receipt.meta.as_ref() == Some(&receipt_meta)
            ));
            assert!(!thread.has_unsettled_submissions());
            assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        });

    let second_sender = connection.defer_next_receipt_response();
    let second = thread.update(cx, |thread, cx| thread.send(vec!["normalized".into()], cx));
    let second_id = second.id;
    second_sender
        .send(Ok(acp_v2::PromptResponse::new("second-id")))
        .expect("second receipt receiver");
    assert!(matches!(
        second.await.expect("second response"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.submission(second_id).expect("second").state,
            SubmissionState::Accepted { echoed: false, .. }
        ));
        assert_eq!(thread.entries().len(), 1);
        assert!(thread.has_unsettled_submissions());
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(
                    acp_v2::RunningStateUpdate::new()
                        .meta(acp_v2::Meta::from_iter([("future".into(), json!(42))])),
                ),
                cx,
            )
            .expect("running");
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.activity_generation(), 1);
        assert!(thread.activity_started_at().is_some());
        assert!(thread.activity_duration().is_some());
        assert!(
            matches!(thread.foreground_state(), Some(acp_v2::StateUpdate::Running(running))
                if running.meta.as_ref().and_then(|meta| meta.get("future")) == Some(&json!(42)))
        );
    });
    let late_sender = connection.defer_next_receipt_response();
    let late = thread.update(cx, |thread, cx| {
        thread.send(vec!["late receipt".into()], cx)
    });
    let late_id = late.id;
    thread.update(cx, |thread, cx| {
        thread.forget_submission(late_id, cx);
        assert!(
            thread.submission(late_id).is_some(),
            "pending receipt cannot be forgotten"
        );
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
                ),
                cx,
            )
            .expect("reported refusal");
    });
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert!(thread.had_error());
        assert_eq!(thread.entries().len(), 1);
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        assert!(thread.activity_duration().is_some());
        assert!(!thread.is_idle_for_retention());
        assert!(matches!(
            thread.submission(late_id).expect("late").state,
            SubmissionState::Pending
        ));
        assert!(
            matches!(thread.foreground_state(), Some(acp_v2::StateUpdate::Idle(idle))
                if idle.stop_reason == Some(acp_v2::StopReason::Refusal))
        );
    });
    assert_eq!(*stopped.borrow(), [(1, Some(acp_v2::StopReason::Refusal))]);
    assert_eq!(*legacy_errors.borrow(), 0);
    late_sender
        .send(Ok(acp_v2::PromptResponse::new("late-id")))
        .expect("late receipt receiver");
    assert!(matches!(
        late.await.expect("late response"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        assert!(matches!(
            thread.submission(late_id).expect("late").state,
            SubmissionState::Accepted { echoed: false, .. }
        ));
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
                ),
                cx,
            )
            .expect("duplicate idle");
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("second-id").content(vec!["normalized".into()]),
                cx,
            )
            .expect("echo after receipt");
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("late-id").content(vec!["agent late echo".into()]),
                cx,
            )
            .expect("echo after late receipt");
    });
    cx.run_until_parked();
    assert_eq!(*stopped.borrow(), [(1, Some(acp_v2::StopReason::Refusal))]);
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.entries().len(), 3);
        assert!(
            thread.submission(second_id).is_none(),
            "older echoed receipt is pruned"
        );
        assert!(matches!(
            thread.submission(late_id).expect("late").state,
            SubmissionState::Accepted { echoed: true, .. }
        ));
        assert!(thread.recoverable_submissions().next().is_none());
        assert!(!thread.has_unsettled_submissions());
        assert!(thread.is_idle_for_retention());
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("second running generation");
        assert_eq!(thread.activity_generation(), 2);
        assert_eq!(thread.latest_submission_id(), Some(late_id));
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::MaxTokens),
                ),
                cx,
            )
            .expect("max tokens");
        assert!(thread.had_error());
        assert_eq!(thread.latest_submission_id(), Some(late_id));
        assert!(matches!(
            thread.submission(late_id).expect("late").state,
            SubmissionState::Accepted { echoed: true, .. }
        ));
        assert!(thread.recoverable_submissions().next().is_none());
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::MaxTokens),
                ),
                cx,
            )
            .expect("duplicate max tokens idle");
    });
    cx.run_until_parked();
    assert_eq!(
        *stopped.borrow(),
        [
            (1, Some(acp_v2::StopReason::Refusal)),
            (2, Some(acp_v2::StopReason::MaxTokens)),
        ]
    );
    for (wire, expected_had_error) in [
        (
            json!({
                "state": "idle",
                "stopReason": "error",
                "error": {"code": -32000, "message": "work failed", "data": {"detail": [1, true]}}
            }),
            true,
        ),
        (json!({"state": "idle", "stopReason": "error"}), true),
        (
            json!({"state": "idle", "stopReason": "error", "error": null}),
            true,
        ),
        (
            json!({"state": "idle", "stopReason": "error", "error": {"message": 42}}),
            true,
        ),
        (
            json!({"state": "idle", "stopReason": "_custom", "detail": {"nested": [null, true]}}),
            false,
        ),
    ] {
        let idle: acp_v2::StateUpdate =
            serde_json::from_value(wire.clone()).expect("idle stop payload");
        let acp_v2::StateUpdate::Idle(details) = &idle else {
            panic!("expected idle");
        };
        let stop_reason = details.stop_reason.clone().expect("stop reason retained");
        if let acp_v2::StopReason::Error(error) = &stop_reason {
            assert_eq!(
                error
                    .error
                    .as_ref()
                    .map(|error| serde_json::to_value(error).expect("error")),
                wire.get("error")
                    .filter(|error| error.get("code").is_some())
                    .cloned(),
            );
        } else {
            assert_eq!(
                stop_reason,
                acp_v2::StopReason::Other(acp_v2::OtherStopReason::new(
                    "_custom",
                    AcpIndexMap::from([("detail".into(), json!({"nested": [null, true]}),)]),
                )),
            );
        }
        let previous_stops = stopped.borrow().len();
        let generation = thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("running");
            assert!(!thread.had_error());
            thread.update_session_state(idle.clone(), cx).expect("idle");
            assert_eq!(thread.foreground_state(), Some(&idle));
            assert_eq!(thread.had_error(), expected_had_error);
            assert_eq!(thread.entries().len(), 3);
            assert!(matches!(
                thread.submission(late_id).expect("accepted receipt").state,
                SubmissionState::Accepted { echoed: true, .. }
            ));
            assert!(thread.recoverable_submissions().next().is_none());
            thread
                .update_session_state(idle.clone(), cx)
                .expect("duplicate idle");
            thread.activity_generation()
        });
        cx.run_until_parked();
        assert_eq!(stopped.borrow().len(), previous_stops + 1);
        assert_eq!(
            stopped.borrow().last(),
            Some(&(generation, Some(stop_reason)))
        );
    }
    assert_eq!(*legacy_errors.borrow(), 0);
    thread.update(cx, |thread, cx| {
        thread.forget_submission(late_id, cx);
        assert!(thread.submission(late_id).is_none());
        assert_eq!(thread.latest_submission_id(), None);
        assert_eq!(thread.entries().len(), 3);
    });
}
