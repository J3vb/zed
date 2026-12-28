use super::*;

#[gpui::test]
async fn test_cancel_send_failure_preserves_legacy_turn(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(StubAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("legacy session");
    let complete = connection.defer_next_prompt_response();
    let running = thread.update(cx, |thread, cx| thread.send(vec!["original".into()], cx));
    cx.run_until_parked();
    let before = thread.read_with(cx, |thread, _| {
        (
            thread.turn_id,
            thread.entries.len(),
            thread.activity_generation(),
        )
    });
    connection.set_next_cancel_error(anyhow!("cancel send failed"));
    let rejected = thread.update(cx, |thread, cx| thread.send(vec!["follow-up".into()], cx));
    assert_eq!(
        rejected
            .await
            .expect_err("failed cancellation prevents follow-up")
            .to_string(),
        "cancel send failed"
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            (
                thread.turn_id,
                thread.entries.len(),
                thread.activity_generation()
            ),
            before
        );
        assert_eq!(thread.status(), ThreadStatus::Generating);
    });
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("original request remains live");
    running.await.expect("original turn completes");
}

#[gpui::test]
async fn test_receipt_disconnect_settles_waiters_and_preserves_recovery(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    let receipt = acp_v2::PromptResponse::new("accepted-id").meta(acp_v2::Meta::from_iter([(
        "retain".into(),
        serde_json::json!([null, 7]),
    )]));
    let accepted = thread.update(cx, |thread, cx| {
        thread.submit_receipt(
            vec!["accepted".into()],
            Task::ready(Ok(receipt.clone())),
            cx,
        )
    });
    let accepted_id = accepted.id;
    assert!(matches!(
        accepted.await.expect("receipt"),
        Some(SubmissionResponse::Accepted(_))
    ));
    let _pending_sender = connection.defer_next_receipt_response();
    let pending = thread.update(cx, |thread, cx| thread.send(vec!["pending".into()], cx));
    let pending_id = pending.id;
    let echoed = thread.update(cx, |thread, cx| {
        thread.submit_receipt(
            vec!["confirmed".into()],
            Task::ready(Ok(acp_v2::PromptResponse::new("confirmed-id"))),
            cx,
        )
    });
    let echoed_id = echoed.id;
    echoed.await.expect("receipt");
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("confirmed-id").content(vec!["confirmed".into()]),
                cx,
            )
            .expect("confirmed echo");
        thread.handle_connection_lost(cx);
        thread.handle_connection_lost(cx);
        assert!(!thread.has_unsettled_submissions());
        assert!(!thread.is_idle_for_retention());
        assert!(
            matches!(&thread.submission(accepted_id).expect("accepted").state,
                SubmissionState::Disconnected { receipt: Some(accepted) } if accepted == &receipt)
        );
        assert!(matches!(
            thread
                .submission(pending_id)
                .expect("unknown acceptance")
                .state,
            SubmissionState::Disconnected { receipt: None }
        ));
        assert!(matches!(
            thread
                .submission(echoed_id)
                .expect("confirmed history")
                .state,
            SubmissionState::Accepted { echoed: true, .. }
        ));
    });
    assert!(
        pending
            .await
            .expect_err("disconnect response")
            .is::<SubmissionDisconnected>()
    );
    thread.update(cx, |thread, cx| {
        assert_eq!(thread.recoverable_submissions().count(), 2);
        for (id, content) in [(accepted_id, "accepted"), (pending_id, "pending")] {
            assert_eq!(
                thread
                    .submission(id)
                    .expect("retained content")
                    .content
                    .as_ref(),
                &[content.into()]
            );
            thread.forget_submission(id, cx);
        }
        assert!(thread.recoverable_submissions().next().is_none());
        assert!(thread.is_idle_for_retention());
    });
}

#[gpui::test]
async fn test_receipt_disconnect_keeps_ready_results_terminal(cx: &mut TestAppContext) {
    init_test(cx);
    let receipt = acp_v2::PromptResponse::new("ready-receipt");
    for response in [Ok(receipt), Err(anyhow!("late failure"))] {
        let expected_receipt = response.as_ref().ok().cloned();
        let (thread, _) = new_receipt_test_thread(cx).await;
        let submission = thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("reported activity");
            let submission = thread.submit_receipt(vec!["ready".into()], Task::ready(response), cx);
            thread.handle_connection_lost(cx);
            submission
        });
        let id = submission.id;
        assert_eq!(submission.await.is_ok(), expected_receipt.is_some());
        thread.read_with(cx, |thread, _| {
            assert!(
                matches!(&thread.submission(id).expect("still disconnected").state,
                        SubmissionState::Disconnected { receipt } if receipt == &expected_receipt)
            );
            assert!(!thread.has_unsettled_submissions());
            assert_eq!(
                thread.foreground_activity(),
                ForegroundActivity::Unconfirmed
            );
        });
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn test_receipt_disconnect_classifies_transport_loss_before_cleanup(cx: &mut TestAppContext) {
    init_test(cx);
    // The SDK's transport-closed errors can only be produced by a real connection, so the
    // agent_servers tests cover them.
    let error = anyhow!("transport stopped").context(SubmissionDisconnected);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let pending = thread.update(cx, |thread, cx| {
        thread.submit_receipt(vec!["unknown".into()], Task::ready(Err(error)), cx)
    });
    let pending_id = pending.id;
    assert!(pending.await.is_err());
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.submission(pending_id).expect("unknown").state,
            SubmissionState::Disconnected { receipt: None }
        ));
        assert!(!thread.has_unsettled_submissions());
    });
}

#[gpui::test]
async fn test_receipt_disconnect_does_not_settle_legacy_prompts(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(StubAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("legacy session");
    let complete = connection.defer_next_prompt_response();
    let submission = thread.update(cx, |thread, cx| thread.send(vec!["legacy".into()], cx));
    let id = submission.id;
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        thread.handle_connection_lost(cx);
        assert!(matches!(
            thread.submission(id).expect("still pending").state,
            SubmissionState::Pending
        ));
        assert!(thread.has_unsettled_submissions());
    });
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("legacy response");
    assert!(matches!(
        submission.await.expect("legacy completion"),
        Some(SubmissionResponse::LegacyCompleted(_))
    ));
}
