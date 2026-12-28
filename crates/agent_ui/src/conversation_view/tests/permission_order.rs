use super::*;

#[gpui::test]
async fn test_permission_action_rejects_unknown_kinds(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    for (action_kind, option_kind) in [
        ("AllowOnce", acp_v2::PermissionOptionKind::AllowOnce),
        ("AllowAlways", acp_v2::PermissionOptionKind::AllowAlways),
        ("RejectOnce", acp_v2::PermissionOptionKind::RejectOnce),
        ("RejectAlways", acp_v2::PermissionOptionKind::RejectAlways),
    ] {
        let (request_id, response) = request_test_tool_authorization_with_options(
            &thread,
            "permission-action",
            PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                "selected",
                "Select",
                option_kind.clone(),
            )]),
            cx,
        );
        cx.run_until_parked();
        let action = crate::AuthorizeToolCall {
            tool_call_id: "permission-action".into(),
            request_id: Some(request_id),
            session_id: Some(session_id.0.to_string()),
            option_id: "selected".into(),
            option_kind: "UnknownPermissionKind".into(),
        };
        conversation_view.update_in(cx, |_, window, cx| {
            window.dispatch_action(action.boxed_clone(), cx);
        });
        cx.run_until_parked();
        thread.read_with(cx, |thread, _| {
            assert!(
                thread.permission_request(request_id).is_some(),
                "unknown action kinds must leave the request pending"
            );
        });

        conversation_view.update_in(cx, |_, window, cx| {
            window.dispatch_action(
                crate::AuthorizeToolCall {
                    option_kind: action_kind.into(),
                    ..action.clone()
                }
                .boxed_clone(),
                cx,
            );
        });
        cx.run_until_parked();
        let acp_thread::RequestPermissionOutcome::Selected(outcome) = response.await else {
            panic!("known permission action should select an option");
        };
        assert_eq!(
            outcome.option_id,
            acp_v2::PermissionOptionId::new("selected")
        );
        assert_eq!(outcome.option_kind, option_kind);
    }
}

#[gpui::test]
async fn test_replaced_permission_ignores_captured_actions(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let first_response = request_test_tool_authorization(&thread, "reused-tool", "allow", cx);
    let first_id = thread.read_with(cx, |thread, _| {
        thread
            .permission_request_for_tool(&"reused-tool".into())
            .expect("first request")
            .id
    });
    let captured_action = crate::AuthorizeToolCall {
        tool_call_id: "reused-tool".into(),
        request_id: Some(first_id),
        session_id: Some(session_id.0.to_string()),
        option_id: "allow".into(),
        option_kind: "AllowOnce".into(),
    };
    let captured_selection = crate::SelectPermissionGranularity {
        tool_call_id: "reused-tool".into(),
        request_id: Some(first_id),
        session_id: Some(session_id.0.to_string()),
        index: 0,
    };
    cx.run_until_parked();
    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(captured_selection.boxed_clone(), cx);
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(
            view.conversation
                .read(cx)
                .permission_selections
                .contains_key(&first_id)
        );
    });

    let second_response = request_test_tool_authorization(&thread, "reused-tool", "allow", cx);
    let second_id = thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(first_id).is_none());
        thread
            .permission_request_for_tool(&"reused-tool".into())
            .expect("successor request")
            .id
    });
    assert_ne!(first_id, second_id);
    assert!(matches!(
        first_response.await,
        acp_thread::RequestPermissionOutcome::Cancelled
    ));
    cx.run_until_parked();
    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(captured_selection.boxed_clone(), cx);
        window.dispatch_action(captured_action.boxed_clone(), cx);
    });
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(first_id, cx)
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        let conversation = view.conversation.read(cx);
        assert!(!conversation.permission_selections.contains_key(&first_id));
        assert!(!conversation.permission_selections.contains_key(&second_id));
        assert!(view.thread.read(cx).permission_request(second_id).is_some());
        assert_eq!(
            view.conversation
                .read(cx)
                .pending_tool_call_count_for_session(&session_id, cx),
            1
        );
    });

    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::AuthorizeToolCall {
                request_id: Some(second_id),
                ..captured_action.clone()
            }
            .boxed_clone(),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(matches!(second_response.await,
            acp_thread::RequestPermissionOutcome::Selected(outcome) if outcome.option_id == "allow".into()));
    thread_view.read_with(cx, |view, cx| {
        assert!(
            view.conversation
                .read(cx)
                .pending_tool_call(&session_id, cx)
                .is_none()
        );
    });
}

#[gpui::test]
async fn test_conversation_multiple_tool_calls_fifo_ordering(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());

    let session_id = acp_v2::SessionId::new("session-1");
    let (thread, conversation) = cx.update(|cx| {
        let thread =
            create_test_acp_thread(None, "session-1", connection.clone(), project.clone(), cx);
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(thread.clone(), cx);
            conversation
        });
        (thread, conversation)
    });

    let _task1 = request_test_tool_authorization(&thread, "tc-1", "allow-1", cx);
    let _task2 = request_test_tool_authorization(&thread, "tc-2", "allow-2", cx);

    cx.read(|cx| {
        let (_, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&session_id, cx)
            .expect("Expected a pending tool call");
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("tc-1"));
    });

    cx.update(|cx| {
        conversation.update(cx, |conversation, cx| {
            conversation.authorize_tool_call(
                session_id.clone(),
                acp_v2::ToolCallId::new("tc-1"),
                SelectedPermissionOutcome::new(
                    acp_v2::PermissionOptionId::new("allow-1"),
                    acp_v2::PermissionOptionKind::AllowOnce,
                ),
                cx,
            );
        });
    });

    cx.run_until_parked();

    cx.read(|cx| {
        let (_, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&session_id, cx)
            .expect("Expected tc-2 to be pending after tc-1 was authorized");
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("tc-2"));
    });

    cx.update(|cx| {
        conversation.update(cx, |conversation, cx| {
            conversation.authorize_tool_call(
                session_id.clone(),
                acp_v2::ToolCallId::new("tc-2"),
                SelectedPermissionOutcome::new(
                    acp_v2::PermissionOptionId::new("allow-2"),
                    acp_v2::PermissionOptionKind::AllowOnce,
                ),
                cx,
            );
        });
    });

    cx.run_until_parked();

    cx.read(|cx| {
        assert!(
            conversation
                .read(cx)
                .pending_tool_call(&session_id, cx)
                .is_none(),
            "Expected no pending tool calls after both were authorized"
        );
    });
}

#[gpui::test]
async fn test_late_permission_registration_uses_owner_order_and_counts(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let root_session_id = acp_v2::SessionId::new("root");
    let child_session_id = acp_v2::SessionId::new("child");
    let (root, child) = cx.update(|cx| {
        let root = create_test_acp_thread(None, "root", connection.clone(), project.clone(), cx);
        let child = create_test_acp_thread(
            Some(root_session_id.clone()),
            "child",
            connection,
            project,
            cx,
        );
        child.update(cx, |thread, cx| {
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::ToolCall(acp_v1::ToolCall::new("second", "Second tool")),
                    cx,
                )
                .expect("tool presentation should be accepted");
        });
        (root, child)
    });
    drop(request_test_tool_authorization(
        &child, "first", "allow", cx,
    ));
    drop(request_test_tool_authorization(
        &child, "second", "allow", cx,
    ));
    let (first_id, second_id) = child.read_with(cx, |thread, _| {
        (
            thread
                .permission_request_for_tool(&"first".into())
                .expect("first request")
                .id,
            thread
                .permission_request_for_tool(&"second".into())
                .expect("second request")
                .id,
        )
    });
    let conversation = cx.update(|cx| {
        cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(root, cx);
            conversation.register_thread(child.clone(), cx);
            conversation
        })
    });
    cx.run_until_parked();
    conversation.read_with(cx, |conversation, cx| {
        assert_eq!(
            conversation.pending_tool_call_for_session(&child_session_id, cx),
            Some("first".into()),
            "Request order must not come from tool-entry order"
        );
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&child_session_id, cx),
            2
        );
        assert_eq!(
            conversation.subagents_awaiting_permission(cx),
            vec![(child_session_id.clone(), 2)]
        );
        assert_eq!(
            conversation
                .pending_tool_call(&root_session_id, cx)
                .expect("child is discoverable")
                .0,
            child_session_id
        );
    });
    cx.update(|cx| {
        child.update(cx, |thread, cx| {
            thread.cancel_permission_request(first_id, cx)
        });
        let conversation = conversation.read(cx);
        assert_eq!(
            conversation.pending_tool_call_for_session(&child_session_id, cx),
            Some("second".into())
        );
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&child_session_id, cx),
            1
        );
        assert_eq!(
            conversation.subagents_awaiting_permission(cx),
            vec![(child_session_id.clone(), 1)]
        );
    });
    cx.update(|cx| {
        child.update(cx, |thread, cx| {
            thread.cancel_permission_request(second_id, cx)
        });
        let conversation = conversation.read(cx);
        assert!(
            conversation
                .pending_tool_call(&root_session_id, cx)
                .is_none()
        );
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&child_session_id, cx),
            0
        );
        assert!(conversation.subagents_awaiting_permission(cx).is_empty());
    });
    cx.run_until_parked();
}
