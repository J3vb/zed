use super::*;

#[gpui::test]
async fn test_pending_receipt_cancellation_signals_without_completing_activity(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    let response = connection.defer_next_receipt_response();
    let submission = thread.update(cx, |thread, cx| thread.send(vec!["pending".into()], cx));
    let id = submission.id;
    thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");
    assert_eq!(
        connection.take_cancel_calls(),
        [thread.read_with(cx, |thread, _| thread.session_id().clone())]
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        assert_eq!(thread.activity_generation(), 0);
        assert!(matches!(
            thread.submission(id).expect("still pending").state,
            SubmissionState::Pending
        ));
    });
    response
        .send(Err(anyhow!(SubmissionCancelled)))
        .expect("receipt observer");
    assert!(submission.await.expect("withdrawn acceptance").is_none());
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.submission(id).expect("cancelled").state,
            SubmissionState::Cancelled
        ));
        assert!(!thread.has_unsettled_submissions());
        assert!(!thread.had_error());
        assert!(thread.entries().is_empty());
    });
    thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");
    assert!(connection.take_cancel_calls().is_empty());
}

#[gpui::test]
async fn test_receipt_echo_uses_only_the_user_message_namespace(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    let sender = connection.defer_next_receipt_response();
    let submission = thread.update(cx, |thread, cx| thread.send(vec!["prompt".into()], cx));
    let submission_id = submission.id;
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("shared").content(vec!["answer".into()]),
                cx,
            )
            .expect("assistant before receipt");
    });
    sender
        .send(Ok(acp_v2::PromptResponse::new("shared")))
        .expect("receipt receiver");
    assert!(matches!(
        submission.await.expect("receipt"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.update(cx, |thread, cx| {
        assert!(matches!(
            thread.submission(submission_id).expect("submission").state,
            SubmissionState::Accepted { echoed: false, .. }
        ));
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("shared").content(vec!["thought".into()]),
                cx,
            )
            .expect("thought after receipt");
        assert!(matches!(
            thread.submission(submission_id).expect("submission").state,
            SubmissionState::Accepted { echoed: false, .. }
        ));
        assert!(thread.has_unsettled_submissions());
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("shared").content(vec!["echo".into()]),
                cx,
            )
            .expect("user echo has its own namespace");
        assert!(matches!(
            thread.submission(submission_id).expect("submission").state,
            SubmissionState::Accepted { echoed: true, .. }
        ));
        assert!(!thread.has_unsettled_submissions());
    });
}

#[gpui::test]
async fn test_reported_activity_survives_rejection_and_idle_keeps_unrelated_actions(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("autonomous running");
    });
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    thread.read_with(cx, |thread, _| {
        assert!(!thread.is_waiting_for_confirmation());
        assert_eq!(thread.activity_generation(), 1);
    });
    let rejected_sender = connection.defer_next_receipt_response();
    let rejected = thread.update(cx, |thread, cx| thread.send(vec!["reject me".into()], cx));
    let rejected_id = rejected.id;
    let pending_sender = connection.defer_next_receipt_response();
    let pending = thread.update(cx, |thread, cx| thread.send(vec!["pending".into()], cx));
    let pending_id = pending.id;
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.latest_submission_id(), Some(pending_id));
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [rejected_id, pending_id],
        );
    });
    rejected_sender
        .send(Err(anyhow!("agent rejected: quota")))
        .expect("rejection receiver");
    assert!(
        rejected
            .await
            .expect_err("rejection must reach caller")
            .to_string()
            .contains("agent rejected: quota")
    );
    thread.read_with(cx, |thread, _| {
        let rejected_record = thread.submission(rejected_id).expect("rejected");
        assert!(matches!(&rejected_record.state,
                SubmissionState::Failed(error) if error.contains("agent rejected: quota")));
        assert_eq!(rejected_record.content.as_ref(), &["reject me".into()]);
        assert_eq!(thread.latest_submission_id(), Some(pending_id));
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [rejected_id, pending_id],
        );
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
        assert!(thread.has_unsettled_submissions());
        assert!(!thread.is_idle_for_retention());
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                cx,
            )
            .expect("requires action");
    });
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    assert!(thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("resume running");
    });
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.activity_generation()),
        1
    );

    let tool_call_id = acp_v2::ToolCallId::new("unrelated-permission");
    let permission = request_test_permission(&thread, tool_call_id.clone(), cx);
    let cancelled = Rc::new(std::cell::Cell::new(false));
    cx.update(|cx| {
        let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
        cx.spawn({
            let cancelled = cancelled.clone();
            async move |_| {
                cancel.await.expect("cancellation succeeds");
                cancelled.set(true);
            }
        })
        .detach();
    });
    cx.run_until_parked();
    assert!(!cancelled.get());
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.foreground_activity()),
        ForegroundActivity::Running
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("reported idle");
    });
    cx.run_until_parked();
    assert!(cancelled.get());
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.read_with(cx, |thread, _| {
        assert!(thread.has_unsettled_submissions());
        assert!(!thread.is_idle_for_retention());
        assert!(thread.entries().iter().any(|entry| matches!(entry,
                AgentThreadEntry::ToolCall(call) if call.authorization_id().is_some())));
    });
    pending_sender
        .send(Ok(acp_v2::PromptResponse::new("pending-id")))
        .expect("pending receipt receiver");
    assert!(matches!(
        pending.await.expect("pending response"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("pending-id").content(vec!["agent echo".into()]),
                cx,
            )
            .expect("pending echo");
    });
    thread.read_with(cx, |thread, _| {
        assert!(!thread.has_unsettled_submissions());
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [rejected_id],
        );
        assert!(!thread.is_idle_for_retention());
    });
    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_call_id,
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Selected(_)
    ));
    thread.update(cx, |thread, cx| {
        assert!(
            !thread.is_idle_for_retention(),
            "failed submission still needs recovery"
        );
        assert_eq!(
            thread
                .submission(rejected_id)
                .expect("recoverable failure")
                .content
                .as_ref(),
            &["reject me".into()]
        );
        thread.forget_submission(rejected_id, cx);
        assert!(thread.submission(rejected_id).is_none());
        assert!(thread.recoverable_submissions().next().is_none());
        assert!(thread.is_idle_for_retention());
    });
}

#[gpui::test]
async fn test_receipt_settlement_survives_observer_drop_without_retaining_thread(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, connection) = new_receipt_test_thread(cx).await;
    let sender = connection.defer_next_receipt_response();
    let submission = thread.update(cx, |thread, cx| thread.send(vec!["unobserved".into()], cx));
    let id = submission.id;
    drop(submission);
    sender
        .send(Ok(acp_v2::PromptResponse::new("unobserved-id")))
        .expect("unobserved receipt receiver");
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert!(matches!(&thread.submission(id).expect("settled").state,
                SubmissionState::Accepted { receipt, echoed: false }
                    if receipt.message_id == "unobserved-id".into()));
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [id]
        );
        assert!(!thread.is_idle_for_retention());
    });

    let pending_sender = connection.defer_next_receipt_response();
    let pending = thread.update(cx, |thread, cx| thread.send(vec!["abandoned".into()], cx));
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [id, pending.id],
        );
    });
    let weak_thread = thread.downgrade();
    drop(pending);
    drop(thread);
    cx.run_until_parked();
    assert!(
        weak_thread.upgrade().is_none(),
        "pending receipt must not retain the thread"
    );
    drop(pending_sender);
}
