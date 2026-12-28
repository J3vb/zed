use super::*;

#[gpui::test]
async fn test_cancel_failure_preserves_draft_and_queued_messages(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(language_model::init);
    for action in ["stop", "interrupt", "queued"] {
        let connection = StubAgentConnection::new().with_receipt_submissions(true);
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
        add_to_workspace(conversation_view.clone(), cx);
        let thread_view = active_thread(&conversation_view, cx);
        let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
        thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("reported running");
        });
        let editor = message_editor(&conversation_view, cx);
        editor.update_in(cx, |editor, window, cx| {
            editor.set_text("keep my draft", window, cx)
        });
        let queued = thread_view.update_in(cx, |view, window, cx| {
            view.add_to_queue(vec!["first queued".into()], vec![], window, cx);
            view.add_to_queue(vec!["second queued".into()], vec![], window, cx);
            view.message_queue
                .iter()
                .map(|entry| (entry.id, entry.content.clone()))
                .collect::<Vec<_>>()
        });
        connection.set_next_cancel_error(anyhow!("cancel send failed"));
        thread_view.update_in(cx, |view, window, cx| match action {
            "stop" => view.cancel_generation(cx),
            "interrupt" => view.interrupt_and_send(window, cx),
            "queued" => {
                let id = view.message_queue.last_id().expect("queued message");
                view.send_queued_message_now(id, window, cx);
            }
            _ => unreachable!(),
        });
        cx.run_until_parked();
        assert!(
            connection.take_receipt_prompt().is_none(),
            "failed stop must not send"
        );
        assert_eq!(
            editor.read_with(cx, |editor, cx| editor.text(cx)),
            "keep my draft"
        );
        assert_eq!(
            thread.read_with(cx, |thread, _| thread.foreground_activity()),
            acp_thread::ForegroundActivity::Running
        );
        thread_view.update_in(cx, |view, window, cx| {
            assert!(view.thread_error.is_some());
            assert_eq!(
                view.message_queue
                    .iter()
                    .map(|entry| (entry.id, entry.content.clone()))
                    .collect::<Vec<_>>(),
                queued
            );
            assert!(
                !view.send_queued_message_after_generation_stopped(false, window, cx),
                "failed stop leaves queue paused"
            );
        });
    }
}

#[gpui::test]
async fn test_reported_stale_stop_and_token_limit_do_not_send_queue(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread_view.update_in(cx, |view, window, cx| {
        view.should_be_following = true;
        view.add_to_queue(vec!["queued".into()], vec![], window, cx);
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running A");
    });
    cx.run_until_parked();
    let generation_a = thread.read_with(cx, |thread, _| thread.activity_generation());
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle A");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running B");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _| {
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.should_be_following);
    });
    assert!(thread.read_with(cx, |thread, _| thread.activity_generation() > generation_a));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle B");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running C");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::MaxTokens),
                ),
                cx,
            )
            .expect("token limit");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(matches!(
            view.thread_error,
            Some(ThreadError::MaxOutputTokens)
        ));
        assert_eq!(view.message_queue.len(), 1);
        assert!(!view.should_be_following);
        assert!(view.turn_fields.turn_started_at.is_none());
        assert!(view.turn_fields._turn_timer_task.is_none());
        assert_eq!(
            view.turn_fields.last_turn_duration,
            thread.read(cx).activity_duration(),
        );
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("independent running");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("independent idle");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(matches!(
            view.thread_error,
            Some(ThreadError::MaxOutputTokens)
        ));
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.turn_fields.turn_started_at.is_none());
        assert!(view.turn_fields._turn_timer_task.is_none());
        assert_eq!(
            view.turn_fields.last_turn_duration,
            thread.read(cx).activity_duration(),
        );
    });
}

#[gpui::test]
async fn test_reported_error_after_acceptance_pauses_queue(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(language_model::init);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let finish_receipt = connection.defer_next_receipt_response();
    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("accepted work", window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    finish_receipt
        .send(Ok(acp_v2::PromptResponse::new("accepted-message")))
        .expect("pending receipt");
    cx.run_until_parked();
    let submission_id =
        thread_view.read_with(cx, |view, _| view.current_submission.expect("submission"));
    thread_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["follow-up".into()], vec![], window, cx);
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running local work");
        thread
            .report_local_execution_error(
                Arc::new(anyhow!(LanguageModelCompletionError::NoApiKey {
                    provider: ZED_CLOUD_PROVIDER_NAME,
                })),
                cx,
            )
            .expect("failed local work");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _| {
        let Some(ThreadError::NoCredentials { provider }) = &view.thread_error else {
            panic!("local provider error classification should be retained");
        };
        assert_eq!(provider.to_string(), ZED_CLOUD_PROVIDER_NAME.to_string());
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.message_queue.auto_send_candidate(false).is_none());
    });
    for (details, expected_message, expected_code) in [
        (
            Some(acp_v2::Error::new(
                acp_v2::ErrorCode::AuthRequired.into(),
                "Sign in again",
            )),
            "Sign in again",
            None,
        ),
        (
            Some(acp_v2::Error::new(-32099, "Backend failed")),
            "Backend failed",
            Some("-32099"),
        ),
        (None, "Agent stopped because of an error", None),
    ] {
        thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("running");
            assert!(thread.local_execution_error().is_none());
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new().stop_reason(
                        acp_v2::StopReason::Error(acp_v2::ErrorStopReason::new().error(details)),
                    )),
                    cx,
                )
                .expect("failed work");
        });
        cx.run_until_parked();
        thread_view.read_with(cx, |view, cx| {
            match view.thread_error.as_ref().expect("reported error") {
                ThreadError::AuthenticationRequired(message) => {
                    assert_eq!(message.as_ref(), expected_message);
                }
                ThreadError::Other {
                    message,
                    acp_error_code,
                } => {
                    assert!(message.contains(expected_message));
                    assert_eq!(acp_error_code.as_deref(), expected_code);
                }
                error => panic!("unexpected error: {error:?}"),
            }
            assert_eq!(view.message_queue.len(), 1);
            assert!(view.message_queue.auto_send_candidate(false).is_none());
            assert!(view.turn_fields.turn_started_at.is_none());
            let thread = view.thread.read(cx);
            assert!(thread.had_error());
            assert!(thread.entries().is_empty());
            assert!(matches!(
                thread
                    .submission(submission_id)
                    .expect("accepted work")
                    .state,
                acp_thread::SubmissionState::Accepted { echoed: false, .. }
            ));
            assert_eq!(
                thread
                    .recoverable_submissions()
                    .map(|(id, _)| id)
                    .collect::<Vec<_>>(),
                [submission_id],
            );
        });
    }
}

#[gpui::test]
async fn test_reported_subagent_failure_is_scoped_to_its_view(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let root_view = active_thread(&conversation_view, cx);
    let (root, conversation) = root_view.read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child_session_id = acp_v2::SessionId::new("reported-child");
    let child_view = conversation_view.update_in(cx, |view, window, cx| {
        let child = create_test_acp_thread(
            Some(root_session_id),
            child_session_id.0.as_ref(),
            Rc::new(StubAgentConnection::new().with_receipt_submissions(true)),
            view.project.clone(),
            cx,
        );
        conversation.update(cx, |conversation, cx| {
            conversation.register_thread(child.clone(), cx);
        });
        let child_view = view.new_thread_view(child, conversation.clone(), false, None, window, cx);
        view.as_connected_mut()
            .expect("connected")
            .threads
            .insert(child_session_id, child_view.clone());
        child_view
    });
    root_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["root follow-up".into()], vec![], window, cx);
    });
    child_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["child follow-up".into()], vec![], window, cx);
        view.thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("child running");
            thread
                .report_local_execution_error(Arc::new(anyhow!(MaxOutputTokensError)), cx)
                .expect("child failure");
        });
    });
    cx.run_until_parked();
    child_view.read_with(cx, |view, _| {
        assert!(matches!(
            view.thread_error,
            Some(ThreadError::MaxOutputTokens)
        ));
        assert!(view.message_queue.auto_send_candidate(false).is_none());
    });
    root_view.read_with(cx, |view, _| {
        assert!(view.thread_error.is_none());
        assert!(view.message_queue.auto_send_candidate(false).is_some());
    });
}
