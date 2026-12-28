use super::*;

#[gpui::test]
async fn test_permission_row_hidden_when_inline_bounds_unavailable(cx: &mut TestAppContext) {
    init_test(cx);

    let (_view, thread_view, entry_ix, cx) =
        setup_pending_permission_thread("perm-no-bounds", cx).await;

    // Pin the scroll top to the entry so it isn't treated as above the
    // viewport, forcing the unmeasured-bounds path we want to exercise.
    thread_view.read_with(cx, |view, _cx| {
        view.list_state.scroll_to(ListOffset {
            item_ix: entry_ix,
            offset_in_item: px(0.0),
        });
    });
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none(),
            "Floating row should stay hidden until the inline prompt has known list bounds"
        );
    });
}

#[gpui::test]
async fn test_pending_tool_call_for_session_scopes_to_that_session(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());

    let session_id_a = acp_v2::SessionId::new("thread-a");
    let session_id_b = acp_v2::SessionId::new("thread-b");
    let (thread_a, thread_b, conversation) = cx.update(|cx| {
        let thread_a =
            create_test_acp_thread(None, "thread-a", connection.clone(), project.clone(), cx);
        let thread_b =
            create_test_acp_thread(None, "thread-b", connection.clone(), project.clone(), cx);
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(thread_a.clone(), cx);
            conversation.register_thread(thread_b.clone(), cx);
            conversation
        });
        (thread_a, thread_b, conversation)
    });

    // Pending tool calls in both threads. Unlike `pending_tool_call`,
    // `pending_tool_call_for_session` must not fall back across threads.
    let _task_a = request_test_tool_authorization(&thread_a, "tc-a", "allow-a", cx);
    let _task_b = request_test_tool_authorization(&thread_b, "tc-b", "allow-b", cx);

    cx.read(|cx| {
        let tool_call_id_a = conversation
            .read(cx)
            .pending_tool_call_for_session(&session_id_a, cx)
            .expect("Expected a pending tool call in thread A");
        assert_eq!(tool_call_id_a, acp_v2::ToolCallId::new("tc-a"));

        let tool_call_id_b = conversation
            .read(cx)
            .pending_tool_call_for_session(&session_id_b, cx)
            .expect("Expected a pending tool call in thread B");
        assert_eq!(tool_call_id_b, acp_v2::ToolCallId::new("tc-b"));
    });
}

#[gpui::test]
async fn test_permission_row_scroll_to_dismisses_row(cx: &mut TestAppContext) {
    init_test(cx);

    let (_view, thread_view, entry_ix, cx) =
        setup_pending_permission_thread("perm-scroll", cx).await;

    // Start off-screen below the viewport. The row is visible because the
    // item has bounds that do not intersect the viewport.
    draw_thread_list_at(
        &thread_view,
        ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        },
        cx,
    );
    thread_view.read_with(cx, |view, _cx| {
        assert!(
            view.list_state.bounds_for_item(entry_ix).is_some(),
            "The tool call entry must be measured for this test to exercise the\
                 \"entry below viewport\" branch. If list overdraw stops measuring\
                 offscreen items, this test needs to drive measurement another way."
        );
    });
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_some()
        );
    });

    // Simulate clicking "Scroll to": the list scrolls to the entry and the
    // measured item bounds intersect the viewport.
    draw_thread_list_at(
        &thread_view,
        ListOffset {
            item_ix: entry_ix,
            offset_in_item: px(0.0),
        },
        cx,
    );

    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none(),
            "Floating row should disappear after scrolling brings the inline prompt into view"
        );
    });
}

#[gpui::test]
async fn test_permission_row_does_not_flicker_when_activity_bar_squeezes_list(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let (_view, thread_view, _entry_ix, cx) =
        setup_pending_permission_thread("perm-flicker", cx).await;

    // Give the pending tool call tall content (like a full plan awaiting
    // approval), so the floating row embedding it dwarfs the panel.
    let thread = thread_view.read_with(cx, |view, _cx| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new("perm-flicker"),
                    acp_v1::ToolCallUpdateFields::new().content(vec![
                        acp_v1::ToolCallContent::Content(acp_v1::Content::new(
                            acp_v1::ContentBlock::Text(acp_v1::TextContent::new(
                                "Plan step\n\n".repeat(100),
                            )),
                        )),
                    ]),
                )),
                cx,
            )
            .expect("tool call content update should be accepted");
    });
    cx.run_until_parked();

    // Park the inline prompt below the viewport so the floating row renders.
    thread_view.read_with(cx, |view, _cx| {
        view.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
    });

    // Drive several real window draws. Each draw lays out the activity bar
    // (containing the floating row) and the conversation list together, so
    // the row's height feeds back into the list viewport height that the
    // next frame's visibility decision is based on. Since showing the row
    // squeezes the list to zero height, a decision that treats a
    // zero-height viewport as "unknown" makes the row's visibility
    // oscillate from frame to frame, flickering between the conversation
    // and the permission prompt.
    let mut row_visibility = Vec::new();
    for _ in 0..4 {
        thread_view.update(cx, |_, cx| cx.notify());
        cx.run_until_parked();
        thread_view.update_in(cx, |view, window, cx| {
            row_visibility.push(
                view.render_main_agent_awaiting_permission(window, cx)
                    .is_some(),
            );
        });
    }
    assert_eq!(
        row_visibility,
        vec![true; 4],
        "Floating row visibility must be stable across frames (false entries mean flicker)"
    );
}

#[gpui::test]
async fn test_permission_row_shown_when_inline_prompt_is_above_viewport(cx: &mut TestAppContext) {
    init_test(cx);

    let (_view, thread_view, entry_ix, cx) =
        setup_pending_permission_thread("perm-above", cx).await;

    let thread = thread_view.read_with(cx, |view, _cx| view.thread.clone());
    thread.update(cx, |thread, cx| {
        let result = thread.handle_session_update(
            acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                "More content".into(),
            )),
            cx,
        );
        assert!(
            result.is_ok(),
            "following assistant message should be accepted"
        );
    });

    draw_thread_list_at(
        &thread_view,
        ListOffset {
            item_ix: entry_ix + 1,
            offset_in_item: px(0.0),
        },
        cx,
    );
    thread_view.read_with(cx, |view, _cx| {
        assert!(
            entry_ix < view.list_state.logical_scroll_top().item_ix,
            "The tool call entry should be above the logical scroll top"
        );
    });
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_some(),
            "Floating row should be visible when the inline prompt is above the viewport"
        );
    });

    // Scrolling up to the entry brings it back into view.
    draw_thread_list_at(
        &thread_view,
        ListOffset {
            item_ix: entry_ix,
            offset_in_item: px(0.0),
        },
        cx,
    );
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none(),
            "Floating row should disappear after scrolling brings the inline prompt into view"
        );
    });
}

#[gpui::test]
async fn test_permission_row_disappears_when_authorized(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, thread_view, _entry_ix, cx) =
        setup_pending_permission_thread("perm-allow", cx).await;

    // Park the inline prompt below the viewport so the floating row would render.
    draw_thread_list_at(
        &thread_view,
        ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        },
        cx,
    );
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_some(),
            "Floating row should be visible before authorizing"
        );
    });

    // Dispatch the same AuthorizeToolCall action the row's Allow button
    // wires up.
    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::AuthorizeToolCall {
                tool_call_id: "perm-allow".to_string(),
                request_id: None,
                session_id: None,
                option_id: "allow".to_string(),
                option_kind: "AllowOnce".to_string(),
            }
            .boxed_clone(),
            cx,
        );
    });
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, cx| {
        assert!(
            view.pending_tool_call(cx).is_none(),
            "Tool call should no longer be pending after Allow is clicked"
        );
    });
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none(),
            "Floating row should disappear once the permission is granted"
        );
    });
}

#[gpui::test]
async fn test_permission_row_ignores_subagent_requests(cx: &mut TestAppContext) {
    init_test(cx);

    // Build a baseline ConversationView with no permission requests, so we
    // have a real `ThreadView` to call `render_main_agent_awaiting_permission` on.
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    let parent_session_id =
        thread_view.read_with(cx, |view, cx| view.thread.read(cx).session_id().clone());
    let conversation = thread_view.read_with(cx, |view, _cx| view.conversation.clone());

    // Attach a subagent thread with a pending tool-call permission request.
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let stub: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let subagent_thread = cx.update(|_window, cx| {
        create_test_acp_thread(
            Some(parent_session_id.clone()),
            "subagent",
            stub,
            project,
            cx,
        )
    });
    conversation.update(cx, |conversation, cx| {
        conversation.register_thread(subagent_thread.clone(), cx);
    });
    let _subagent_task =
        request_test_tool_authorization(&subagent_thread, "sub-tc", "allow-sub", cx);
    cx.run_until_parked();

    cx.read(|cx| {
        assert!(
            conversation
                .read(cx)
                .pending_tool_call_for_session(&parent_session_id, cx)
                .is_none(),
            "Subagent requests must not surface as pending in the parent session"
        );
        assert!(
            !conversation
                .read(cx)
                .subagents_awaiting_permission(cx)
                .is_empty(),
            "Subagent permission row should still see the pending request"
        );
    });

    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none(),
            "Subagent permission requests should not trigger the main-agent floating row"
        );
    });
}
