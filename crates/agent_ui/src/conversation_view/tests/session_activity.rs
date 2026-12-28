use super::*;

#[gpui::test]
async fn test_receipt_submission_waits_for_echo_and_reported_idle(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let message_editor = message_editor(&conversation_view, cx);
    let finish_receipt = connection.defer_next_receipt_response();

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("receipt prompt", window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let submission_id = thread_view.read_with(cx, |view, cx| {
        assert_eq!(view.thread.read(cx).entries().len(), 0);
        view.current_submission.expect("submission created")
    });
    let copy_selector: &'static str =
        Box::leak(format!("copy-submission-{}", submission_id.as_u64()).into_boxed_str());
    assert!(
        cx.debug_bounds(copy_selector).is_none(),
        "a fresh submission should not flash its status row"
    );
    cx.executor()
        .advance_clock(thread_view::UNSETTLED_SUBMISSION_REVEAL_DELAY);
    cx.run_until_parked();
    assert!(cx.debug_bounds(copy_selector).is_some());
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running state update");
    });
    cx.run_until_parked();
    thread_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["queued".into()], vec![], window, cx);
    });
    finish_receipt
        .send(Ok(acp_v2::PromptResponse::new("receipt-echo")))
        .expect("receipt response pending");
    cx.run_until_parked();

    assert!(cx.debug_bounds(copy_selector).is_some());
    thread_view.read_with(cx, |view, cx| {
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.turn_fields.turn_started_at.is_some());
        assert!(matches!(
            view.thread
                .read(cx)
                .submission(submission_id)
                .map(|record| &record.state),
            Some(acp_thread::SubmissionState::Accepted { echoed: false, .. })
        ));
        assert!(view.thread.read(cx).entries().is_empty());
    });

    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("receipt-echo").content(vec!["receipt prompt".into()]),
                cx,
            )
            .expect("echo update");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds(copy_selector).is_none());
    thread_view.read_with(cx, |view, cx| {
        assert!(matches!(
            view.thread
                .read(cx)
                .submission(submission_id)
                .map(|record| &record.state),
            Some(acp_thread::SubmissionState::Accepted { echoed: true, .. })
        ));
        assert_eq!(view.thread.read(cx).entries().len(), 1);
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.turn_fields.turn_started_at.is_some());
    });

    let finish_queued = connection.defer_next_receipt_response();
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle state update");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _| {
        assert!(view.turn_fields.turn_started_at.is_none());
        assert_eq!(view.message_queue.len(), 0);
    });
    finish_queued
        .send(Ok(acp_v2::PromptResponse::new("queued-echo")))
        .expect("queued submission pending");
    cx.run_until_parked();
}

#[gpui::test]
async fn test_unconfirmed_activity_allows_manual_send_but_defers_automatic_queue(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation.clone(), cx);
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| thread.mark_activity_unconfirmed(cx));
    view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["queued".into()], vec![], window, cx);
        assert!(!view.send_queued_message_after_generation_stopped(false, window, cx));
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-unconfirmed").is_some());
    assert!(connection.take_receipt_prompt().is_none());
    let response = connection.defer_next_receipt_response();
    message_editor(&conversation, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("manual", window, cx);
    });
    cx.run_until_parked();
    let button = cx.debug_bounds("ICON-Send").expect("manual send button");
    cx.simulate_click(button.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        connection.take_receipt_prompt(),
        Some(vec!["manual".into()])
    );
    response
        .send(Ok(acp_v2::PromptResponse::new("manual")))
        .expect("receipt");
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("manual").content(vec!["manual".into()]),
                cx,
            )
            .expect("echo");
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        assert_eq!(view.thread.read(cx).status(), ThreadStatus::Unconfirmed);
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.thread_error.is_none());
        assert!(view.turn_fields.turn_started_at.is_none());
        assert!(view.turn_fields.last_turn_duration.is_none());
        assert!(!view.generating_indicator_in_list);
    });
    let response = connection.defer_next_receipt_response();
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Cancelled),
                ),
                cx,
            )
            .expect("first confirmed idle");
    });
    cx.run_until_parked();
    assert_eq!(
        connection.take_receipt_prompt(),
        Some(vec!["queued".into()])
    );
    response
        .send(Ok(acp_v2::PromptResponse::new("queued")))
        .expect("queued receipt");
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("queued").content(vec!["queued".into()]),
                cx,
            )
            .expect("queued echo");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-unconfirmed").is_none());
    view.read_with(cx, |view, cx| {
        assert!(view.message_queue.is_empty());
        assert_eq!(view.thread.read(cx).activity_generation(), 0);
        assert!(view.turn_fields.last_turn_duration.is_none());
    });
}

#[gpui::test]
async fn test_unknown_activity_hides_generating_without_ending_the_turn(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation.clone(), cx);
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());

    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running");
    });
    cx.run_until_parked();
    let turn_started_at = view.read_with(cx, |view, _| {
        assert!(view.generating_indicator_in_list);
        view.turn_fields
            .turn_started_at
            .expect("reported activity starts a turn")
    });

    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Unknown(acp_v2::UnknownStateUpdate::new()),
                cx,
            )
            .expect("unknown");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-unknown").is_some());
    view.read_with(cx, |view, _| {
        assert!(!view.generating_indicator_in_list);
        assert_eq!(view.turn_fields.turn_started_at, Some(turn_started_at));
        assert!(view.turn_fields.last_turn_duration.is_none());
    });

    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running again");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("activity-unknown").is_none());
    view.read_with(cx, |view, _| {
        assert!(view.generating_indicator_in_list);
        assert_eq!(view.turn_fields.turn_started_at, Some(turn_started_at));
    });
}

#[gpui::test]
async fn test_unconfirmed_stop_and_send_waits_for_confirmed_idle(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| thread.mark_activity_unconfirmed(cx));
    let editor = message_editor(&conversation, cx);
    editor.update_in(cx, |editor, window, cx| {
        editor.set_text("after stop", window, cx)
    });
    let response = connection.defer_next_receipt_response();
    view.update_in(cx, |view, window, cx| view.interrupt_and_send(window, cx));
    cx.run_until_parked();
    assert_eq!(connection.take_cancel_calls().len(), 1);
    assert!(connection.take_receipt_prompt().is_none());
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "after stop"
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                cx,
            )
            .expect("late blocked snapshot");
    });
    cx.run_until_parked();
    assert!(connection.take_receipt_prompt().is_none());
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("confirmed idle");
    });
    cx.run_until_parked();
    assert_eq!(
        connection.take_receipt_prompt(),
        Some(vec!["after stop".into()])
    );
    response
        .send(Ok(acp_v2::PromptResponse::new("after-stop")))
        .expect("receipt");
    cx.run_until_parked();
}
