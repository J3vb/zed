use super::*;

#[gpui::test]
async fn test_auto_sending_queued_messages_preserves_focus(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (background_conversation, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(background_conversation.clone(), cx);
    let background_thread = active_thread(&background_conversation, cx);
    message_editor(&background_conversation, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("first", window, cx);
    });
    background_thread.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let session_id = background_thread.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["second".into()], vec![], window, cx);
        view.add_to_queue(vec!["third".into()], vec![], window, cx);
        view.thread.read(cx).session_id().clone()
    });

    let foreground_conversation = background_conversation.update_in(cx, |view, window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                view.agent.clone(),
                view.connection_store.clone(),
                view.connection_key.clone(),
                None,
                None,
                None,
                None,
                None,
                view.workspace.clone(),
                view.project.clone(),
                view.thread_store.clone(),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();
    add_to_workspace(foreground_conversation.clone(), cx);
    let foreground_editor = message_editor(&foreground_conversation, cx);
    foreground_editor.update_in(cx, |editor, window, cx| {
        editor.focus_handle(cx).focus(window, cx);
    });
    cx.simulate_input("before");

    for (remaining, expected_text) in [(1, "before typing"), (0, "before typing typing")] {
        connection.end_turn(session_id.clone(), acp_v1::StopReason::EndTurn);
        cx.run_until_parked();

        background_thread.read_with(cx, |view, cx| {
            assert_eq!(view.message_queue.len(), remaining);
            assert_eq!(view.thread.read(cx).status(), ThreadStatus::Generating);
        });
        foreground_editor.update_in(cx, |editor, window, cx| {
            assert!(editor.focus_handle(cx).is_focused(window));
        });
        cx.simulate_input(" typing");
        assert_eq!(
            foreground_editor.read_with(cx, |editor, cx| editor.text(cx)),
            expected_text
        );
        assert!(
            message_editor(&background_conversation, cx)
                .read_with(cx, |editor, cx| { editor.is_empty(cx) })
        );
    }
}

#[gpui::test]
async fn test_manual_queued_message_sends_focus_composer(cx: &mut TestAppContext) {
    init_test(cx);

    for send_now in [false, true] {
        let (conversation, cx) =
            setup_conversation_view(StubAgentServer::default_response(), cx).await;
        add_to_workspace(conversation.clone(), cx);
        let thread_view = active_thread(&conversation, cx);
        thread_view.update_in(cx, |view, window, cx| {
            view.add_to_queue(vec!["queued".into()], vec![], window, cx);
            let entry = view.message_queue.first().expect("queued message");
            let id = entry.id;
            entry.editor.focus_handle(cx).focus(window, cx);
            if send_now {
                view.send_queued_message_now(id, window, cx);
            } else {
                view.send(window, cx);
            }
            assert!(view.message_queue.is_empty());
            assert!(view.message_editor.focus_handle(cx).is_focused(window));
        });
        cx.run_until_parked();
        message_editor(&conversation, cx).update_in(cx, |editor, window, cx| {
            assert!(editor.focus_handle(cx).is_focused(window));
        });
    }
}

#[gpui::test]
async fn test_queued_message_steer_defaults_off_and_toggles(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let server = cx.update(|cx| {
        language_model::LanguageModelRegistry::test(cx);
        <dyn fs::Fs>::set_global(fs.clone(), cx);
        let thread_store = cx.new(|cx| ThreadStore::new(cx));
        NativeAgentServer::new(fs, thread_store)
    });
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let native_thread = conversation_view
        .read_with(cx, |view, cx| view.as_native_thread(cx))
        .expect("native steering target");

    let id = active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
        thread.message_queue.first_id().unwrap()
    });
    cx.run_until_parked();

    // Default: steering is off, so the message waits for end-of-generation
    // rather than interrupting the agent at the next boundary.
    active_thread(&conversation_view, cx).read_with(cx, |thread, _cx| {
        assert!(
            !thread.message_queue.front_wants_steer(),
            "steering should default off"
        );
    });

    assert!(!native_thread.read_with(cx, |thread, _| thread.end_turn_at_next_boundary()));
    active_thread(&conversation_view, cx).update(cx, |thread, cx| {
        thread.message_queue.toggle_steer(id);
        thread.sync_queue_flag_to_native_thread(cx);
    });
    active_thread(&conversation_view, cx).read_with(cx, |thread, _cx| {
        assert!(
            thread.message_queue.front_wants_steer(),
            "steering should be on after toggling"
        );
    });
    assert!(native_thread.read_with(cx, |thread, _| thread.end_turn_at_next_boundary()));
    active_thread(&conversation_view, cx).update(cx, |view, cx| {
        view.message_queue
            .entry_by_id_mut(id)
            .expect("front source")
            .content = vec![acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future",
            Default::default(),
        ))];
        view.sync_queue_flag_to_native_thread(cx);
        assert!(view.message_queue.front_wants_steer());
    });
    assert!(!native_thread.read_with(cx, |thread, _| thread.end_turn_at_next_boundary()));
}
