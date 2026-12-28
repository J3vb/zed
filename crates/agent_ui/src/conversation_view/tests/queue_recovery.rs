use super::*;

#[gpui::test]
async fn test_stale_send_result_preserves_new_prompt(cx: &mut TestAppContext) {
    init_test(cx);

    for (responses_are_errors, defer_contents) in [(false, false), (true, false), (true, true)] {
        let connection = StubAgentConnection::new();
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
        add_to_workspace(conversation_view.clone(), cx);
        let thread_view = active_thread(&conversation_view, cx);
        let message_editor = message_editor(&conversation_view, cx);

        let finish_first = connection.defer_next_prompt_response();
        message_editor.update_in(cx, |editor, window, cx| {
            editor.set_text("first", window, cx);
        });
        thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
        cx.run_until_parked();

        thread_view.update_in(cx, |view, _window, cx| view.cancel_generation(cx));
        cx.run_until_parked();
        let finish_second = connection.defer_next_prompt_response();
        message_editor.update_in(cx, |editor, window, cx| {
            editor.set_text("second", window, cx);
        });
        let finish_contents = if defer_contents {
            let (sender, receiver) = futures::channel::oneshot::channel();
            thread_view.update_in(cx, |view, window, cx| {
                let contents = cx.spawn(async move |_, _| {
                    receiver.await?;
                    anyhow::Ok(Some((vec!["second".into()], Vec::new())))
                });
                view.send_content(contents, false, window, cx);
            });
            Some(sender)
        } else {
            thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
            None
        };
        cx.run_until_parked();

        thread_view.read_with(cx, |view, cx| {
            if defer_contents {
                assert!(view.is_loading_contents);
                assert_eq!(view.thread.read(cx).status(), ThreadStatus::Idle);
            } else {
                assert_eq!(view.thread.read(cx).status(), ThreadStatus::Generating);
                assert!(matches!(
                    view.in_flight_prompt(cx).as_deref(),
                    Some([acp_v2::ContentBlock::Text(text)]) if text.text == "second"
                ));
            }
            assert!(view.thread_error.is_none());
        });

        let first_response = if responses_are_errors {
            Err(anyhow!("stale prompt failed"))
        } else {
            Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
        };
        finish_first
            .send(first_response)
            .expect("first prompt response should still be pending");
        cx.run_until_parked();
        if let Some(finish_contents) = finish_contents {
            finish_contents
                .send(())
                .expect("second contents are pending");
            cx.run_until_parked();
        }

        thread_view.read_with(cx, |view, cx| {
            assert_eq!(view.thread.read(cx).status(), ThreadStatus::Generating);
            assert!(view.turn_fields.turn_started_at.is_some());
            assert!(matches!(
                view.in_flight_prompt(cx).as_deref(),
                Some([acp_v2::ContentBlock::Text(text)]) if text.text == "second"
            ));
            assert!(view.thread_error.is_none());
        });

        let second_response = if responses_are_errors {
            Err(anyhow!("current prompt failed"))
        } else {
            Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
        };
        finish_second
            .send(second_response)
            .expect("second prompt response should be pending");
        cx.run_until_parked();
        thread_view.read_with(cx, |view, cx| {
                assert_eq!(view.thread.read(cx).status(), ThreadStatus::Idle);
                assert!(view.turn_fields.turn_started_at.is_none());
                if responses_are_errors {
                    assert!(matches!(
                        &view.thread_error,
                        Some(ThreadError::Other { message, .. }) if message.as_ref() == "current prompt failed"
                    ));
                    assert!(matches!(
                        view.in_flight_prompt(cx).as_deref(),
                        Some([acp_v2::ContentBlock::Text(text)]) if text.text == "second"
                    ));
                } else {
                    assert!(view.thread_error.is_none());
                    assert!(view.in_flight_prompt(cx).is_none());
                }
            });
    }
}

#[gpui::test]
async fn test_queue_resumes_after_stop_and_new_message(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("first", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| {
        let source = vec![acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future",
            Default::default(),
        ))];
        view.add_to_queue(source.clone(), vec![], window, cx);
        let id = view
            .message_queue
            .first_id()
            .expect("unsupported queued source");
        let latest = view.thread.read(cx).latest_submission_id();
        view.send_queued_message_now(id, window, cx);
        assert_eq!(
            view.message_queue
                .entry_by_id(id)
                .expect("source retained")
                .content,
            source
        );
        assert!(view.message_queue.can_fast_track());
        view.send(window, cx);
        assert_eq!(
            view.message_queue
                .entry_by_id(id)
                .expect("fast-track source retained")
                .content,
            source
        );
        assert!(!view.send_queued_message_after_generation_stopped(false, window, cx));
        assert_eq!(
            view.message_queue
                .entry_by_id(id)
                .expect("automatic source retained")
                .content,
            source
        );
        assert_eq!(view.thread.read(cx).status(), ThreadStatus::Generating);
        assert_eq!(view.thread.read(cx).latest_submission_id(), latest);
        view.remove_from_queue(id, cx);
    });

    // Queue a follow-up while the agent is generating.
    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
    });

    // User stops generation: the queued message must NOT be sent.
    active_thread(&conversation_view, cx)
        .update_in(cx, |thread, _window, cx| thread.cancel_generation(cx));
    cx.run_until_parked();

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 1, "stopping must not send the queued message");

    // User sends a new message, which should resume queue auto-processing.
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("second", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let session_id = conversation_view.read_with(cx, |view, cx| {
        view.active_thread()
            .unwrap()
            .read(cx)
            .thread
            .read(cx)
            .session_id()
            .clone()
    });

    // When this generation completes, the queued message should be picked
    // up automatically (regression test for the "frozen queue" bug).
    connection.end_turn(session_id, acp_v1::StopReason::EndTurn);
    cx.run_until_parked();

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(
        queue_len, 0,
        "queued message should be auto-sent after the user re-engages"
    );
}
