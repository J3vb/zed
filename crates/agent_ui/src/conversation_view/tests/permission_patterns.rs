use super::*;

#[gpui::test]
async fn test_tool_permission_buttons_edit_file_with_path_pattern(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("edit-file-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Edit `src/main.rs`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options =
        ToolPermissionContext::new(EditFileTool::NAME, vec!["src/main.rs".to_string()])
            .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

    // Disable notifications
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
        editor.set_text("Edit the main file", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify the options
    conversation_view.read_with(cx, |conversation_view, cx| {
        let thread = conversation_view
            .active_thread()
            .expect("Thread should exist")
            .read(cx)
            .thread
            .clone();
        let thread = thread.read(cx);

        let tool_call = thread.entries().iter().find_map(|entry| {
            if let acp_thread::AgentThreadEntry::ToolCall(call) = entry {
                Some(call)
            } else {
                None
            }
        });

        assert!(tool_call.is_some(), "Expected a tool call entry");
        let tool_call = tool_call.unwrap();

        if let Some(authorization) = tool_call
            .authorization_id()
            .and_then(|id| thread.permission_request(id))
        {
            let options = authorization.legacy_options().expect("legacy options");
            let PermissionOptions::Dropdown(choices) = options else {
                panic!("Expected dropdown permission options");
            };

            let labels: Vec<&str> = choices
                .iter()
                .map(|choice| choice.allow.name.as_ref())
                .collect();
            assert!(
                labels.contains(&"Always for edit file"),
                "Missing 'Always for edit file' option"
            );
            assert!(
                labels.contains(&"Always for `src/`"),
                "Missing path pattern option"
            );
        } else {
            panic!("Expected WaitingForConfirmation status");
        }
    });
}

#[gpui::test]
async fn test_tool_permission_buttons_fetch_with_domain_pattern(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("fetch-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Fetch `https://docs.rs/gpui`",
    )
    .kind(acp_v1::ToolKind::Fetch);

    let permission_options =
        ToolPermissionContext::new(FetchTool::NAME, vec!["https://docs.rs/gpui".to_string()])
            .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

    // Disable notifications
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
        editor.set_text("Fetch the docs", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify the options
    conversation_view.read_with(cx, |conversation_view, cx| {
        let thread = conversation_view
            .active_thread()
            .expect("Thread should exist")
            .read(cx)
            .thread
            .clone();
        let thread = thread.read(cx);

        let tool_call = thread.entries().iter().find_map(|entry| {
            if let acp_thread::AgentThreadEntry::ToolCall(call) = entry {
                Some(call)
            } else {
                None
            }
        });

        assert!(tool_call.is_some(), "Expected a tool call entry");
        let tool_call = tool_call.unwrap();

        if let Some(authorization) = tool_call
            .authorization_id()
            .and_then(|id| thread.permission_request(id))
        {
            let options = authorization.legacy_options().expect("legacy options");
            let PermissionOptions::Dropdown(choices) = options else {
                panic!("Expected dropdown permission options");
            };

            let labels: Vec<&str> = choices
                .iter()
                .map(|choice| choice.allow.name.as_ref())
                .collect();
            assert!(
                labels.contains(&"Always for fetch"),
                "Missing 'Always for fetch' option"
            );
            assert!(
                labels.contains(&"Always for `docs.rs`"),
                "Missing domain pattern option"
            );
        } else {
            panic!("Expected WaitingForConfirmation status");
        }
    });
}

#[gpui::test]
async fn test_tool_permission_buttons_without_pattern(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("terminal-no-pattern-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `./deploy.sh --production`",
    )
    .kind(acp_v1::ToolKind::Edit);

    // No pattern button since ./deploy.sh doesn't match the alphanumeric pattern
    let permission_options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["./deploy.sh --production".to_string()],
    )
    .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

    // Disable notifications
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
        editor.set_text("Run the deploy script", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify only 2 options (no pattern button when command doesn't match pattern)
    conversation_view.read_with(cx, |conversation_view, cx| {
        let thread = conversation_view
            .active_thread()
            .expect("Thread should exist")
            .read(cx)
            .thread
            .clone();
        let thread = thread.read(cx);

        let tool_call = thread.entries().iter().find_map(|entry| {
            if let acp_thread::AgentThreadEntry::ToolCall(call) = entry {
                Some(call)
            } else {
                None
            }
        });

        assert!(tool_call.is_some(), "Expected a tool call entry");
        let tool_call = tool_call.unwrap();

        if let Some(authorization) = tool_call
            .authorization_id()
            .and_then(|id| thread.permission_request(id))
        {
            let options = authorization.legacy_options().expect("legacy options");
            let PermissionOptions::Dropdown(choices) = options else {
                panic!("Expected dropdown permission options");
            };

            assert_eq!(
                choices.len(),
                2,
                "Expected 2 permission options (no pattern option)"
            );

            let labels: Vec<&str> = choices
                .iter()
                .map(|choice| choice.allow.name.as_ref())
                .collect();
            assert!(
                labels.contains(&"Always for terminal"),
                "Missing 'Always for terminal' option"
            );
            assert!(
                labels.contains(&"Only this time"),
                "Missing 'Only this time' option"
            );
            // Should NOT contain a pattern option
            assert!(
                !labels.iter().any(|l| l.contains("commands")),
                "Should not have pattern option"
            );
        } else {
            panic!("Expected WaitingForConfirmation status");
        }
    });
}
