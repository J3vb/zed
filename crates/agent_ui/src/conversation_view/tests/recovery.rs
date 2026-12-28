use super::*;

#[gpui::test]
async fn test_authentication_preserves_receipt_session_and_input(cx: &mut TestAppContext) {
    init_test(cx);
    for inserted in [false, true] {
        let method_id = acp_v2::AuthMethodId::new("login");
        let connection = StubAgentConnection::new()
            .with_receipt_submissions(true)
            .with_supports_load_session(true)
            .with_auth_methods(vec![acp_v2::AuthMethod::Agent(
                acp_v2::AuthMethodAgent::new(method_id.clone(), "Sign in"),
            )]);
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
        add_to_workspace(conversation_view.clone(), cx);
        let thread_view = active_thread(&conversation_view, cx);
        let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
        let message_editor = message_editor(&conversation_view, cx);
        let respond = connection.defer_next_receipt_response();
        message_editor.update_in(cx, |editor, window, cx| {
            editor.set_text("retain this prompt", window, cx);
        });
        thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
        cx.run_until_parked();
        assert!(connection.take_receipt_prompt().is_some());
        let submission_id = thread.read_with(cx, |thread, _| {
            thread.latest_submission_id().expect("submission")
        });
        thread_view.update_in(cx, |view, window, cx| {
            view.add_to_queue(vec!["queued follow-up".into()], vec![], window, cx);
        });
        if inserted {
            respond
                .send(Ok(acp_v2::PromptResponse::new("accepted")))
                .expect("receipt");
            thread.update(cx, |thread, cx| {
                thread
                    .upsert_user_message(
                        acp_v2::UserMessage::new("accepted")
                            .content(vec!["retain this prompt".into()]),
                        cx,
                    )
                    .expect("retained accepted message");
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                        cx,
                    )
                    .expect("running");
            });
            cx.run_until_parked();
            thread.update(cx, |thread, cx| {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(
                            acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Error(
                                acp_v2::ErrorStopReason::new()
                                    .error(acp_v2::Error::new(-32000, "Sign in")),
                            )),
                        ),
                        cx,
                    )
                    .expect("post-insertion authentication failure");
            });
        } else {
            respond
                .send(Err(anyhow!(acp_v2::Error::new(-32000, "Sign in"))))
                .expect("rejection");
        }
        cx.run_until_parked();
        thread_view.read_with(cx, |view, _| {
            assert!(matches!(
                view.thread_error,
                Some(ThreadError::AuthenticationRequired(_))
            ));
        });
        message_editor.update_in(cx, |editor, window, cx| {
            editor.set_text("newer draft", window, cx);
        });
        let authenticate = cx
            .debug_bounds("authenticate-submission")
            .expect("authentication");
        cx.simulate_click(authenticate.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(
            message_editor.read_with(cx, |editor, cx| editor.text(cx)),
            "newer draft"
        );

        for cancelled in [false, true] {
            let login = connection.defer_next_authenticate_response();
            conversation_view.update_in(cx, |view, window, cx| {
                view.authenticate(method_id.clone(), window, cx)
            });
            login
                .send(Err(if cancelled {
                    anyhow!(acp_v2::Error::new(-32800, "Authentication cancelled"))
                } else {
                    anyhow!("Authentication failed")
                }))
                .expect("authentication response");
            cx.run_until_parked();
            conversation_view.read_with(cx, |view, cx| {
                assert!(matches!(
                    &view.as_connected().expect("connection").auth_state,
                    AuthState::Unauthenticated {
                        pending_auth_method: None,
                        description: Some(_),
                        ..
                    }
                ));
                assert_eq!(view.root_thread_view().expect("same view"), thread_view);
                assert_eq!(thread_view.read(cx).thread, thread);
            });
            assert_eq!(
                message_editor.read_with(cx, |editor, cx| editor.text(cx)),
                "newer draft"
            );
            assert!(connection.take_receipt_prompt().is_none());
        }
        let login = connection.defer_next_authenticate_response();
        conversation_view.update_in(cx, |view, window, cx| {
            view.authenticate(method_id.clone(), window, cx)
        });
        login.send(Ok(())).expect("successful login");
        cx.run_until_parked();
        conversation_view.read_with(cx, |view, _| {
            assert!(
                view.as_connected()
                    .expect("authenticated")
                    .auth_state
                    .is_ok()
            );
            assert_eq!(
                view.root_thread_view().expect("same view after login"),
                thread_view
            );
        });
        thread_view.read_with(cx, |view, cx| {
            assert_eq!(view.thread, thread);
            assert_eq!(view.message_editor.read(cx).text(cx), "newer draft");
            assert_eq!(view.message_queue.len(), 1);
            assert!(view.message_queue.auto_send_candidate(false).is_none());
            assert!(view.thread_error.is_none());
        });
        thread.read_with(cx, |thread, _| {
            let original = thread.submission(submission_id).expect("retained original");
            assert_eq!(original.content.as_ref(), &["retain this prompt".into()]);
            assert_eq!(
                matches!(original.state, acp_thread::SubmissionState::Accepted { .. }),
                inserted
            );
            assert_eq!(
                matches!(original.state, acp_thread::SubmissionState::Failed(_)),
                !inserted
            );
            assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        });
        assert!(
            connection.take_receipt_prompt().is_none(),
            "login must not resend input or drain the queue"
        );
    }
}

#[gpui::test]
async fn test_receipt_recovery_preserves_draft_and_copies_failed_submission(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let message_editor = message_editor(&conversation_view, cx);
    let reject = connection.defer_next_receipt_response();
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("first rejected text", window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    let first_id = thread.read_with(cx, |thread, _| {
        thread.latest_submission_id().expect("first submission")
    });
    reject
        .send(Err(anyhow!("first rejected")))
        .expect("rejection receiver");
    cx.run_until_parked();
    assert!(thread_view.read_with(cx, |view, _| view.thread_error.is_some()));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running after rejection");
    });
    cx.run_until_parked();
    assert!(thread_view.read_with(cx, |view, _| view.thread_error.is_some()));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle after independent activity");
    });
    cx.run_until_parked();

    let accept = connection.defer_next_receipt_response();
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("second un-echoed text", window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    let second_id = thread.read_with(cx, |thread, _| {
        thread.latest_submission_id().expect("second submission")
    });
    accept
        .send(Ok(acp_v2::PromptResponse::new("second-echo")))
        .expect("receipt receiver");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(thread_view::UNSETTLED_SUBMISSION_REVEAL_DELAY);
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .recoverable_submissions()
                .map(|(id, _)| id)
                .collect::<Vec<_>>(),
            [first_id, second_id]
        );
    });
    let first_copy: &'static str =
        Box::leak(format!("copy-submission-{}", first_id.as_u64()).into_boxed_str());
    let second_copy: &'static str =
        Box::leak(format!("copy-submission-{}", second_id.as_u64()).into_boxed_str());
    let first_restore: &'static str =
        Box::leak(format!("restore-submission-{}", first_id.as_u64()).into_boxed_str());
    assert!(cx.debug_bounds(first_copy).is_some());
    assert!(cx.debug_bounds(second_copy).is_some());
    let copy = cx
        .debug_bounds(first_copy)
        .expect("failed submission copy button");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    assert_eq!(
        cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text())),
        Some("first rejected text".to_string())
    );

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("keep this draft", window, cx);
    });
    let restore = cx
        .debug_bounds(first_restore)
        .expect("failed submission restore button");
    cx.simulate_click(restore.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        message_editor.read_with(cx, |editor, cx| editor.text(cx)),
        "keep this draft"
    );
    assert!(thread.read_with(cx, |thread, _| thread.submission(first_id).is_some()));
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("", window, cx);
    });
    let restore = cx
        .debug_bounds(first_restore)
        .expect("failed submission remains restorable");
    cx.simulate_click(restore.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        message_editor.read_with(cx, |editor, cx| editor.text(cx)),
        "first rejected text"
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .submission(first_id)
                .expect("retained original")
                .content
                .as_ref(),
            &[acp_v2::ContentBlock::from("first rejected text")],
        );
    });
    assert!(cx.debug_bounds(first_copy).is_some());
    thread.update(cx, |thread, cx| thread.forget_submission(first_id, cx));
    cx.run_until_parked();
    assert!(thread.read_with(cx, |thread, _| thread.submission(first_id).is_none()));
    assert!(cx.debug_bounds(first_copy).is_none());
    assert!(cx.debug_bounds(second_copy).is_some());
}

#[gpui::test]
async fn test_reconnect_without_full_replay_keeps_saved_input(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let editor = message_editor(&conversation_view, cx);
    let _pending_sender = connection.defer_next_receipt_response();
    editor.update_in(cx, |editor, window, cx| {
        editor.set_text("unknown content", window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    let pending_id = thread.read_with(cx, |thread, _| {
        thread.latest_submission_id().expect("pending")
    });
    assert!(connection.take_receipt_prompt().is_some());
    editor.update_in(cx, |editor, window, cx| {
        editor.set_text("keep my draft", window, cx);
    });
    thread.update(cx, |thread, cx| thread.handle_connection_lost(cx));
    cx.run_until_parked();
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.text(cx)),
        "keep my draft"
    );
    conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _| {
        assert!(matches!(&view.server_state,
            ServerState::LoadError { error } if error.to_string().contains("full history replay")
        ));
        assert!(view.recovery.is_some());
    });
    let copy = cx
        .debug_bounds("copy-saved-agent-input")
        .expect("saved input remains accessible");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    let saved: serde_json::Value = serde_json::from_str(
        &cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("saved input"),
    )
    .expect("JSON export");
    assert_eq!(saved["draft"][0]["text"], "keep my draft");
    assert_eq!(saved["submissions"][0][0][0]["text"], "unknown content");
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread
                .submission(pending_id)
                .expect("original record")
                .state,
            acp_thread::SubmissionState::Disconnected { receipt: None }
        ));
    });
    assert!(connection.take_receipt_prompt().is_none());
}

#[gpui::test]
async fn test_hidden_command_marker_keeps_empty_editor_mode(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .upsert_local_user_message(acp_thread::ClientUserMessageId::new(), Vec::new(), cx)
            .expect("retained command marker");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert_eq!(view.thread.read(cx).entries().len(), 1);
        assert!(view.thread.read(cx).edit_target(0, cx).is_none());
        assert!(matches!(
            view.message_editor.read(cx).editor().read(cx).mode(),
            editor::EditorMode::Full { .. }
        ));
    });
    thread.update(cx, |thread, cx| {
        thread
            .upsert_local_user_message(
                acp_thread::ClientUserMessageId::new(),
                vec!["visible prompt".into()],
                cx,
            )
            .expect("visible prompt");
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(matches!(
            view.message_editor.read(cx).editor().read(cx).mode(),
            editor::EditorMode::AutoHeight { .. }
        ));
    });
}
