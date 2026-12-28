use super::*;

#[gpui::test]
async fn test_authorize_tool_call_action_triggers_authorization(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("action-test-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `cargo test`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo test".to_string()])
            .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    cx.update(|_window, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Run tests", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify tool call is waiting for confirmation
    conversation_view.read_with(cx, |conversation_view, cx| {
        let tool_call = conversation_view.pending_tool_call(cx);
        assert!(
            tool_call.is_some(),
            "Expected a tool call waiting for confirmation"
        );
    });

    // Dispatch the AuthorizeToolCall action (simulating dropdown menu selection)
    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::AuthorizeToolCall {
                tool_call_id: "action-test-1".to_string(),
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

    // Verify tool call is no longer waiting for confirmation (was authorized)
    conversation_view.read_with(cx, |conversation_view, cx| {
        let tool_call = conversation_view.pending_tool_call(cx);
        assert!(
            tool_call.is_none(),
            "Tool call should no longer be waiting for confirmation after AuthorizeToolCall action"
        );
    });
}

#[gpui::test]
async fn test_authorize_tool_call_action_with_pattern_option(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("pattern-action-test-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `npm install`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec!["npm install".to_string()])
            .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options.clone(),
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    cx.update(|_window, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Install dependencies", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Find the pattern option ID (the choice with non-empty sub_patterns)
    let pattern_option = match &permission_options {
        PermissionOptions::Dropdown(choices) => choices
            .iter()
            .find(|choice| !choice.sub_patterns.is_empty())
            .map(|choice| &choice.allow)
            .expect("Should have a pattern option for npm command"),
        _ => panic!("Expected dropdown permission options"),
    };

    // Dispatch action with the pattern option (simulating "Always allow `npm` commands")
    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::AuthorizeToolCall {
                tool_call_id: "pattern-action-test-1".to_string(),
                request_id: None,
                session_id: None,
                option_id: pattern_option.option_id.0.to_string(),
                option_kind: "AllowAlways".to_string(),
            }
            .boxed_clone(),
            cx,
        );
    });

    cx.run_until_parked();

    // Verify tool call was authorized
    conversation_view.read_with(cx, |conversation_view, cx| {
        let tool_call = conversation_view.pending_tool_call(cx);
        assert!(
            tool_call.is_none(),
            "Tool call should be authorized after selecting pattern option"
        );
    });
}
