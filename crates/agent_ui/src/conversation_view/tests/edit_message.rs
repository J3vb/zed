use super::*;

#[gpui::test]
async fn test_message_editing_cancel(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Response".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Original message to edit", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    let user_message_editor = conversation_view.read_with(cx, |view, cx| {
        assert_eq!(
            view.active_thread()
                .and_then(|active| active.read(cx).editing_message),
            None
        );

        view.active_thread()
            .map(|active| &active.read(cx).entry_view_state)
            .as_ref()
            .unwrap()
            .read(cx)
            .entry(0)
            .unwrap()
            .message_editor()
            .unwrap()
            .clone()
    });

    // Focus
    cx.focus(&user_message_editor);
    conversation_view.read_with(cx, |view, cx| {
        assert_eq!(
            view.active_thread()
                .and_then(|active| active.read(cx).editing_message),
            Some(0)
        );
    });

    // Edit
    user_message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Edited message content", window, cx);
    });

    // Cancel
    user_message_editor.update_in(cx, |_editor, window, cx| {
        window.dispatch_action(Box::new(editor::actions::Cancel), cx);
    });

    conversation_view.read_with(cx, |view, cx| {
        assert_eq!(
            view.active_thread()
                .and_then(|active| active.read(cx).editing_message),
            None
        );
    });

    user_message_editor.read_with(cx, |editor, cx| {
        assert_eq!(editor.text(cx), "Original message to edit");
    });
}

#[gpui::test]
async fn test_v2_regenerate_waits_for_rewind_before_resending(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| cx.update_flags(false, vec!["acp-beta".into()]));
    let connection = StubAgentConnection::new()
        .with_supports_truncate(false)
        .with_receipt_submissions(true);
    let (conversation, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation.clone(), cx);
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("earlier").content(vec!["Earlier".into()]),
                cx,
            )
            .expect("previous reply");
    });
    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("prompt").content(vec!["Original".into()]),
                cx,
            )
            .expect("prompt");
        thread.apply_cursor_update(
            acp_v2::CursorUpdate::new("cursor").anchor(acp_v2::CursorAnchor::AgentMessage(
                acp_v2::CursorMessageAnchor::new("earlier", acp_v2::CursorAnchorPosition::After),
            )),
            cx,
        );
    });
    cx.run_until_parked();
    let editor = view.read_with(cx, |view, cx| {
        view.entry_view_state
            .read(cx)
            .entry(1)
            .and_then(|entry| entry.message_editor())
            .cloned()
            .expect("prompt editor")
    });
    assert!(editor.read_with(cx, |editor, cx| editor.editor().read(cx).read_only(cx)));
    let edit = |cx: &mut VisualTestContext| {
        let capabilities =
            acp_v2::CursorCapabilities::new().rewind(acp_v2::CursorRewindCapabilities::new());
        thread.update(cx, |thread, cx| {
            thread.apply_cursor_update(
                acp_v2::CursorUpdate::new("cursor").capabilities(capabilities),
                cx,
            )
        });
        cx.run_until_parked();
        cx.focus(&editor);
        editor.update_in(cx, |editor, window, cx| {
            assert!(!editor.editor().read(cx).read_only(cx));
            editor.set_text("Edited", window, cx);
        });
    };
    let regenerate = |cx: &mut VisualTestContext| {
        let response = connection.defer_next_rewind_response();
        view.update_in(cx, |view, window, cx| {
            view.regenerate(1, editor.clone(), window, cx)
        });
        cx.run_until_parked();
        response
    };

    edit(cx);
    regenerate(cx)
        .send(Err(anyhow::anyhow!("Agent busy")))
        .expect("pending rewind");
    cx.run_until_parked();
    assert!(view.read_with(cx, |view, _| view.thread_error.is_some()));
    assert_eq!(editor.update(cx, |editor, cx| editor.text(cx)), "Edited");
    assert!(connection.take_receipt_prompt().is_none());

    regenerate(cx)
        .send(Err(agent_client_protocol::Error::invalid_params().into()))
        .expect("pending rewind");
    cx.run_until_parked();
    assert!(editor.read_with(cx, |editor, cx| editor.editor().read(cx).read_only(cx)));
    assert!(connection.take_receipt_prompt().is_none());
    thread.read_with(cx, |thread, _| {
        let (_, saved) = thread.recoverable_submissions().next().expect("saved edit");
        assert_eq!(
            saved.content.as_ref(),
            &[acp_v2::ContentBlock::from("Edited")]
        );
    });

    edit(cx);
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running");
    });
    let receipt = connection.defer_next_receipt_response();
    let action_log = thread.read_with(cx, |thread, _| thread.action_log().clone());
    let buffer = cx.update(|_, cx| {
        let buffer = cx.new(|cx| Buffer::local("original", cx));
        action_log.update(cx, |log, cx| log.buffer_read(buffer.clone(), cx));
        buffer.update(cx, |buffer, cx| buffer.set_text("edited by the agent", cx));
        action_log.update(cx, |log, cx| log.buffer_edited(buffer.clone(), cx));
        buffer
    });
    cx.run_until_parked();
    assert_eq!(
        action_log.read_with(cx, |log, cx| log.changed_buffers(cx).count()),
        1
    );
    view.update_in(cx, |view, window, cx| {
        view.add_to_queue(vec!["Queued".into()], vec![], window, cx);
    });
    let confirmed = regenerate(cx);
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Cancelled),
                ),
                cx,
            )
            .expect("cancelled");
    });
    cx.run_until_parked();
    assert!(connection.take_receipt_prompt().is_none());
    thread.update(cx, |thread, cx| {
        thread
            .apply_session_rewound("cursor".into(), cx)
            .expect("rewind update");
    });
    cx.run_until_parked();
    assert!(connection.take_receipt_prompt().is_none());
    assert_eq!(thread.read_with(cx, |thread, _| thread.entries().len()), 1);
    confirmed.send(Ok(())).expect("pending rewind");
    cx.run_until_parked();
    assert_eq!(
        connection.take_receipt_prompt(),
        Some(vec!["Edited".into()])
    );
    assert_eq!(
        buffer.read_with(cx, |buffer, _| buffer.text()),
        "edited by the agent"
    );
    assert_eq!(
        action_log.read_with(cx, |log, cx| log.changed_buffers(cx).count()),
        1
    );
    view.read_with(cx, |view, _| {
        assert_eq!(view.message_queue.len(), 1);
        assert!(view.editing_message.is_none());
        assert!(view.thread_error.is_none());
    });
    receipt
        .send(Ok(acp_v2::PromptResponse::new("replacement")))
        .expect("receipt");
    cx.run_until_parked();
}

#[gpui::test]
async fn test_user_message_is_editable_when_thread_can_rewind(cx: &mut TestAppContext) {
    assert!(user_message_is_editable(StubAgentConnection::new(), false, cx).await);
}

#[gpui::test]
async fn test_user_message_is_read_only_without_truncate(cx: &mut TestAppContext) {
    let connection = StubAgentConnection::new().with_supports_truncate(false);
    assert!(!user_message_is_editable(connection, false, cx).await);
}

#[gpui::test]
async fn test_subagent_user_message_is_read_only(cx: &mut TestAppContext) {
    assert!(!user_message_is_editable(StubAgentConnection::new(), true, cx).await);
}

async fn user_message_is_editable(
    connection: StubAgentConnection,
    subagent: bool,
    cx: &mut TestAppContext,
) -> bool {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let thread = if subagent {
        let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
        let child = conversation_view.update(cx, |view, cx| {
            create_test_acp_thread(
                Some(root_session_id),
                "child",
                Rc::new(connection.clone()),
                view.project.clone(),
                cx,
            )
        });
        root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
        child
    } else {
        root
    };
    thread
        .update(cx, |thread, cx| {
            thread.upsert_local_user_message(ClientUserMessageId::new(), vec!["Hello".into()], cx)
        })
        .expect("user message");
    cx.run_until_parked();

    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    conversation_view.read_with(cx, |view, cx| {
        let thread_view = view.thread_view(&session_id).expect("thread view");
        let thread_view = thread_view.read(cx);
        let read_only = thread_view
            .entry_view_state
            .read(cx)
            .entry(0)
            .and_then(|entry| entry.message_editor())
            .expect("user message editor")
            .read(cx)
            .editor()
            .read(cx)
            .read_only(cx);
        let can_edit = thread_view.thread.read(cx).edit_target(0, cx).is_some();
        assert_eq!(can_edit, !read_only);
        can_edit
    })
}
