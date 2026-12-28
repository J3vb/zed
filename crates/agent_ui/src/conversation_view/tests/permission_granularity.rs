use super::*;

#[gpui::test]
async fn test_granularity_selection_updates_state(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("granularity-test-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `cargo build`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".to_string()])
            .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options.clone(),
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (thread_view, cx) = setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(thread_view.clone(), cx);

    cx.update(|_window, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let message_editor = message_editor(&thread_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Build the project", window, cx);
    });

    active_thread(&thread_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify default granularity is the last option (index 2 = "Only this time")
    thread_view.read_with(cx, |thread_view, cx| {
        let state = thread_view.active_thread().unwrap();
        let state = state.read(cx);
        let request_id = state
            .thread
            .read(cx)
            .permission_request_for_tool(&tool_call_id)
            .expect("permission request exists")
            .id;
        let selected = state
            .conversation
            .read(cx)
            .permission_selections
            .get(&request_id);
        assert!(
            selected.is_none(),
            "Should have no selection initially (defaults to last)"
        );
    });

    // Select the first option (index 0 = "Always for terminal")
    thread_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::SelectPermissionGranularity {
                tool_call_id: "granularity-test-1".to_string(),
                request_id: None,
                session_id: None,
                index: 0,
            }
            .boxed_clone(),
            cx,
        );
    });

    cx.run_until_parked();

    // Verify the selection was updated
    thread_view.read_with(cx, |thread_view, cx| {
        let state = thread_view.active_thread().unwrap();
        let state = state.read(cx);
        let request_id = state
            .thread
            .read(cx)
            .permission_request_for_tool(&tool_call_id)
            .expect("permission request exists")
            .id;
        let selected = state
            .conversation
            .read(cx)
            .permission_selections
            .get(&request_id);
        assert_eq!(
            selected.and_then(|s| s.choice_index()),
            Some(0),
            "Should have selected index 0"
        );
    });
}

#[gpui::test]
async fn test_toggle_command_pattern_toggles_only_clicked_pattern(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let (thread, conversation) = active_thread(&conversation_view, cx).read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    // A chained command gets one pattern row per sub-command (`ls`, `git status`, `git log`).
    let options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["ls && git status && git log".into()],
    )
    .build_permission_options();
    let (request_id, _response) =
        request_test_tool_authorization_with_options(&thread, "pipeline", options, cx);

    let toggle = |pattern_index, cx: &mut VisualTestContext| {
        conversation.update(cx, |conversation, cx| {
            conversation.toggle_permission_pattern(&session_id, request_id, pattern_index, cx);
            match conversation.permission_selections.get(&request_id) {
                Some(thread_view::PermissionSelection::SelectedPatterns(checked)) => {
                    let mut checked = checked.clone();
                    checked.sort();
                    Some(checked)
                }
                Some(thread_view::PermissionSelection::Choice(_)) => {
                    panic!("toggling a pattern must not select a dropdown choice")
                }
                None => None,
            }
        })
    };
    // An index with no matching row must not enter pattern mode.
    assert_eq!(toggle(99, cx), None);
    // The first click on a row other than the first checks only that row.
    assert_eq!(toggle(1, cx), Some(vec![1]));
    // Later clicks add only their own row...
    assert_eq!(toggle(0, cx), Some(vec![0, 1]));
    // ...and remove only their own row.
    assert_eq!(toggle(1, cx), Some(vec![0]));
    // Unchecking the last row goes back to the default selection.
    assert_eq!(toggle(0, cx), None);
}

#[gpui::test]
async fn test_allow_button_uses_selected_granularity(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("allow-granularity-test-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `npm install`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec!["npm install".to_string()])
            .build_permission_options();

    // Verify we have the expected options
    let PermissionOptions::Dropdown(choices) = &permission_options else {
        panic!("Expected dropdown permission options");
    };

    assert_eq!(choices.len(), 3);
    assert!(
        choices[0]
            .allow
            .option_id
            .0
            .contains("always_allow:terminal")
    );
    assert!(
        choices[1]
            .allow
            .option_id
            .0
            .contains("always_allow:terminal")
    );
    assert!(!choices[1].sub_patterns.is_empty());
    assert_eq!(choices[2].allow.option_id.0.as_ref(), "allow");

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options.clone(),
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (thread_view, cx) = setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(thread_view.clone(), cx);

    cx.update(|_window, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let message_editor = message_editor(&thread_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Install dependencies", window, cx);
    });

    active_thread(&thread_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Select the pattern option (index 1 = "Always for `npm` commands")
    thread_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            crate::SelectPermissionGranularity {
                tool_call_id: "allow-granularity-test-1".to_string(),
                request_id: None,
                session_id: None,
                index: 1,
            }
            .boxed_clone(),
            cx,
        );
    });

    cx.run_until_parked();

    // Simulate clicking the Allow button by dispatching AllowOnce action
    // which should use the selected granularity
    active_thread(&thread_view, cx).update_in(cx, |view, window, cx| {
        view.allow_once(&AllowOnce, window, cx)
    });

    cx.run_until_parked();

    // Verify tool call was authorized
    thread_view.read_with(cx, |thread_view, cx| {
        let tool_call = thread_view.pending_tool_call(cx);
        assert!(
            tool_call.is_none(),
            "Tool call should be authorized after Allow with pattern granularity"
        );
    });
}

#[gpui::test]
async fn test_deny_button_uses_selected_granularity(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("deny-granularity-test-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `git push`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec!["git push".to_string()])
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
        editor.set_text("Push changes", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Use default granularity (last option = "Only this time")
    // Simulate clicking the Deny button
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| {
        view.reject_once(&RejectOnce, window, cx)
    });

    cx.run_until_parked();

    // Verify tool call was rejected (no longer waiting for confirmation)
    conversation_view.read_with(cx, |conversation_view, cx| {
        let tool_call = conversation_view.pending_tool_call(cx);
        assert!(
            tool_call.is_none(),
            "Tool call should be rejected after Deny"
        );
    });
}

#[gpui::test]
async fn test_option_id_transformation_for_allow() {
    let permission_options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["cargo build --release".to_string()],
    )
    .build_permission_options();

    let PermissionOptions::Dropdown(choices) = permission_options else {
        panic!("Expected dropdown permission options");
    };

    let allow_ids: Vec<String> = choices
        .iter()
        .map(|choice| choice.allow.option_id.0.to_string())
        .collect();

    assert!(allow_ids.contains(&"allow".to_string()));
    assert_eq!(
        allow_ids
            .iter()
            .filter(|id| *id == "always_allow:terminal")
            .count(),
        2,
        "Expected two always_allow:terminal IDs (one whole-tool, one pattern with sub_patterns)"
    );
}

#[gpui::test]
async fn test_option_id_transformation_for_deny() {
    let permission_options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["cargo build --release".to_string()],
    )
    .build_permission_options();

    let PermissionOptions::Dropdown(choices) = permission_options else {
        panic!("Expected dropdown permission options");
    };

    let deny_ids: Vec<String> = choices
        .iter()
        .map(|choice| choice.deny.option_id.0.to_string())
        .collect();

    assert!(deny_ids.contains(&"deny".to_string()));
    assert_eq!(
        deny_ids
            .iter()
            .filter(|id| *id == "always_deny:terminal")
            .count(),
        2,
        "Expected two always_deny:terminal IDs (one whole-tool, one pattern with sub_patterns)"
    );
}
