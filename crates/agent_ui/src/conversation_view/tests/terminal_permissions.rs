use super::*;

#[gpui::test]
async fn test_terminal_permission_buttons_remain_visible_with_long_output(cx: &mut TestAppContext) {
    init_test(cx);

    assert_floating_terminal_permission_buttons_visible(
        "printf output",
        &"output line\n".repeat(200),
        cx,
    )
    .await;
}

#[gpui::test]
async fn test_terminal_permission_buttons_remain_visible_with_long_command(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    // A command long enough that, rendered in full, it is far taller than
    // the window (e.g. an agent writing a file with a shell heredoc).
    let long_command = format!(
        "cat > generated.rs <<'EOF'\n{}EOF",
        "fn generated_line() {}\n".repeat(300)
    );
    assert_floating_terminal_permission_buttons_visible(&long_command, "", cx).await;
}

async fn assert_floating_terminal_permission_buttons_visible(
    command: &str,
    output: &str,
    cx: &mut TestAppContext,
) {
    let terminal_id = acp_v1::TerminalId::new("floating-terminal");
    let tool_call_id = acp_v2::ToolCallId::new("floating-terminal");
    let permission_options =
        ToolPermissionContext::new(TerminalTool::NAME, vec![command.to_string()])
            .build_permission_options();
    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(
        acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0.clone()), command)
            .kind(acp_v1::ToolKind::Execute)
            .status(acp_v1::ToolCallStatus::Pending)
            .content(vec![acp_v1::ToolCallContent::Terminal(
                acp_v1::Terminal::new(terminal_id.clone()),
            )]),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    cx.simulate_resize(size(px(480.), px(320.)));
    add_to_workspace_with_size(conversation_view.clone(), true, cx);

    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let lower_terminal = cx.new(|cx| {
        terminal::TerminalBuilder::new_display_only(
            Default::default(),
            terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            util::paths::PathStyle::local(),
        )
        .subscribe(cx)
    });
    thread.update(cx, |thread, cx| {
        thread.register_terminal_created(
            acp_v2::TerminalId::new(terminal_id.0.clone()),
            command.to_string(),
            None,
            None,
            lower_terminal.clone(),
            cx,
        );
    });
    lower_terminal.update(cx, |terminal, cx| {
        terminal.write_output(output.as_bytes(), cx);
    });

    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text(&"Earlier context\n".repeat(100), window, cx);
    });
    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let entry_view_state = thread_view.read_with(cx, |view, _| view.entry_view_state.clone());
    entry_view_state.update(cx, |state, cx| {
        state.expand_tool_call(tool_call_id);
        cx.notify();
    });
    // Scroll the inline tool call out of view so the floating
    // awaiting-confirmation row renders it instead.
    thread_view.update(cx, |view, cx| {
        view.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.),
        });
        cx.notify();
    });
    cx.run_until_parked();

    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let permission_buttons_selector = format!("PERMISSION_BUTTONS-{session_id}-Only this time");
    let permission_buttons = cx
        .debug_bounds(Box::leak(permission_buttons_selector.into_boxed_str()))
        .expect("terminal permission buttons should be rendered");
    let floating_body = cx
        .debug_bounds("floating-terminal-tool-call-body")
        .expect("the command and its output should render in a bounded floating body");
    let viewport = cx.update(|window, _| window.viewport_size());

    assert!(
        floating_body.bottom() <= permission_buttons.top(),
        "the scrollable body must end before the permission buttons, got {floating_body:?} and {permission_buttons:?}",
    );
    assert!(
        permission_buttons.top() >= px(0.) && permission_buttons.bottom() <= viewport.height,
        "terminal permission buttons should remain inside the viewport, got {permission_buttons:?} in {viewport:?}",
    );
}

#[gpui::test]
async fn test_tool_permission_buttons_terminal_with_pattern(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("terminal-1");
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
        "Run `cargo build --release`",
    )
    .kind(acp_v1::ToolKind::Edit);

    let permission_options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["cargo build --release".to_string()],
    )
    .build_permission_options();

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id.clone(),
        permission_options,
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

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
        editor.set_text("Run cargo build", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify the tool call is in WaitingForConfirmation state with the expected options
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

        // Verify it's waiting for confirmation
        assert!(
            matches!(
                tool_call.status(),
                acp_thread::ToolCallStatus::WaitingForConfirmation
            ),
            "Expected WaitingForConfirmation status, got {:?}",
            tool_call.status()
        );

        // Verify the options count (granularity options only, no separate Deny option)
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
                3,
                "Expected 3 permission options (granularity only)"
            );

            // Verify specific button labels (now using neutral names)
            let labels: Vec<&str> = choices
                .iter()
                .map(|choice| choice.allow.name.as_ref())
                .collect();
            assert!(
                labels.contains(&"Always for terminal"),
                "Missing 'Always for terminal' option"
            );
            assert!(
                labels.contains(&"Always for `cargo build` commands"),
                "Missing pattern option"
            );
            assert!(
                labels.contains(&"Only this time"),
                "Missing 'Only this time' option"
            );
        }
    });
}
