use super::*;

#[gpui::test]
async fn test_terminal_snapshots_reuse_the_read_only_tool_view(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("tool")
                    .title("Run command")
                    .kind(acp_v2::ToolKind::Execute)
                    .status(acp_v2::ToolCallStatus::Completed)
                    .content(vec![acp_v2::ToolCallContent::Terminal(
                        acp_v2::Terminal::new("display"),
                    )]),
                cx,
            )
            .expect("reference before terminal state");
    });
    cx.run_until_parked();
    let entry_state = thread_view.read_with(cx, |view, _| view.entry_view_state.clone());
    entry_state.update(cx, |state, cx| {
        state.expand_tool_call(acp_v2::ToolCallId::new("tool"));
        cx.notify();
    });
    let terminal = thread.read_with(cx, |thread, _| {
        thread
            .terminal(acp_v2::TerminalId::new("display"))
            .expect("placeholder")
    });
    let renderer = terminal.read_with(cx, |terminal, _| terminal.inner().clone());
    let terminal_view = entry_state.read_with(cx, |state, _| {
        state
            .entry(0)
            .and_then(|entry| entry.terminal(&terminal))
            .expect("terminal view")
    });
    assert!(terminal_view.read_with(cx, |view, _| view.is_read_only()));

    thread.update(cx, |thread, cx| {
        thread
            .upsert_display_terminal(
                "display".into(),
                acp_thread::DisplayTerminalPatch {
                    capabilities: Default::default(),
                    command: agent_client_protocol::schema::MaybeUndefined::Value(
                        "actual command".into(),
                    ),
                    output: agent_client_protocol::schema::MaybeUndefined::Value(
                        acp_thread::DisplayTerminalOutput {
                            data: b"old output".to_vec(),
                            meta: None,
                        },
                    ),
                    exit_status: agent_client_protocol::schema::MaybeUndefined::Value(
                        acp_v2::TerminalExitStatus::new().exit_code(7),
                    ),
                    ..Default::default()
                },
                cx,
            )
            .expect("terminal snapshot");
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("terminal-tool-failed-Some(7)").is_some());
    assert!(
        renderer
            .read_with(cx, |terminal, _| terminal.get_content())
            .contains("old output")
    );

    thread.update(cx, |thread, cx| {
        thread
            .upsert_display_terminal(
                "display".into(),
                acp_thread::DisplayTerminalPatch {
                    capabilities: Default::default(),
                    output: agent_client_protocol::schema::MaybeUndefined::Value(
                        acp_thread::DisplayTerminalOutput {
                            data: b"new output".to_vec(),
                            meta: None,
                        },
                    ),
                    ..Default::default()
                },
                cx,
            )
            .expect("replace output without changing completion");
    });
    cx.run_until_parked();
    renderer.read_with(cx, |terminal, _| {
        let content = terminal.get_content();
        assert!(content.contains("new output"));
        assert!(!content.contains("old output"));
    });
    assert!(cx.debug_bounds("terminal-tool-failed-Some(7)").is_some());
    assert!(cx.debug_bounds("ICON-Stop").is_none());
    assert_eq!(
        terminal.read_with(cx, |terminal, _| terminal.inner().clone()),
        renderer
    );
    assert_eq!(
        entry_state.read_with(cx, |state, _| state
            .entry(0)
            .and_then(|entry| entry.terminal(&terminal))),
        Some(terminal_view),
    );

    thread.update(cx, |thread, cx| {
        thread
            .upsert_display_terminal(
                "display".into(),
                acp_thread::DisplayTerminalPatch {
                    capabilities: Default::default(),
                    output: agent_client_protocol::schema::MaybeUndefined::Null,
                    exit_status: agent_client_protocol::schema::MaybeUndefined::Null,
                    ..Default::default()
                },
                cx,
            )
            .expect("clear output and exit information");
    });
    cx.run_until_parked();
    assert!(
        renderer
            .read_with(cx, |terminal, _| terminal.get_content())
            .is_empty()
    );
    assert!(cx.debug_bounds("terminal-tool-failed-Some(7)").is_none());
}

#[gpui::test]
async fn test_display_terminal_does_not_move_to_background_when_tool_completes(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for (exit_status, failure_selector) in [
        (
            acp_v1::TerminalExitStatus::new().exit_code(7),
            "terminal-tool-failed-Some(7)",
        ),
        (
            acp_v1::TerminalExitStatus::new().signal("SIGTERM"),
            "terminal-tool-failed-None",
        ),
        (
            acp_v1::TerminalExitStatus::new().exit_code(u32::MAX),
            "terminal-tool-failed-Some(4294967295)",
        ),
    ] {
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
        add_to_workspace_with_size(conversation_view.clone(), true, cx);
        let thread_view = active_thread(&conversation_view, cx);
        let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
        let terminal_id = acp_v1::TerminalId::new("provider-terminal");
        let tool_id = acp_v2::ToolCallId::new("provider-tool");
        let terminal = cx.new(|cx| {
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
        let display_terminal = terminal.clone();
        thread.update(cx, |thread, cx| {
            thread.on_terminal_provider_event(
                acp_thread::TerminalProviderEvent::Created {
                    terminal_id: terminal_id.clone(),
                    label: "provider command".into(),
                    cwd: None,
                    output_byte_limit: None,
                    terminal,
                },
                cx,
            );
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::ToolCall(
                        acp_v1::ToolCall::new(
                            acp_v1::ToolCallId::new(tool_id.0.clone()),
                            "provider command",
                        )
                        .kind(acp_v1::ToolKind::Execute)
                        .status(acp_v1::ToolCallStatus::InProgress)
                        .content(vec![acp_v1::ToolCallContent::Terminal(
                            acp_v1::Terminal::new(terminal_id.clone()),
                        )]),
                    ),
                    cx,
                )
                .expect("terminal tool call");
        });
        cx.run_until_parked();
        let entry_state = thread_view.read_with(cx, |view, _| view.entry_view_state.clone());
        entry_state.update(cx, |state, cx| {
            state.expand_tool_call(tool_id.clone());
            cx.notify();
        });
        let acp_terminal = thread.read_with(cx, |thread, _| {
            thread
                .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
                .expect("terminal tool call should contain a terminal")
        });
        let terminal_view = entry_state.read_with(cx, |state, _| {
            state
                .entry(0)
                .and_then(|entry| entry.terminal(&acp_terminal))
                .expect("terminal tool card should contain a terminal view")
        });
        assert!(terminal_view.read_with(cx, |view, _| view.is_read_only()));

        display_terminal.update(cx, |terminal, _| {
            assert!(terminal.take_input_log().is_empty());
        });
        terminal_view.update_in(cx, |view, window, cx| {
            window.focus(&view.focus_handle(cx), cx);
        });
        cx.simulate_keystrokes("a");
        assert!(
            display_terminal
                .update(cx, |terminal, _| terminal.take_input_log())
                .is_empty(),
            "input dispatched to a display-only terminal view must not reach the lower terminal",
        );

        thread.update(cx, |thread, cx| {
            thread.on_terminal_provider_event(
                acp_thread::TerminalProviderEvent::Output {
                    terminal_id: terminal_id.clone(),
                    data: b"provider output remains visible".to_vec(),
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(
            display_terminal
                .read_with(cx, |terminal, _| terminal.get_content())
                .contains("provider output remains visible"),
            "provider output should continue to render in a read-only terminal",
        );
        assert!(cx.debug_bounds("ICON-Stop").is_none());
        thread.update(cx, |thread, cx| {
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(tool_id.0.clone()),
                        acp_v1::ToolCallUpdateFields::new()
                            .status(acp_v1::ToolCallStatus::Completed),
                    )),
                    cx,
                )
                .expect("tool completion");
        });
        cx.run_until_parked();
        assert!(entry_state.read_with(cx, |state, _| state.is_tool_call_expanded(&tool_id)));
        assert!(cx.debug_bounds(failure_selector).is_none());
        thread.update(cx, |thread, cx| {
            thread.on_terminal_provider_event(
                acp_thread::TerminalProviderEvent::Exit {
                    terminal_id,
                    status: exit_status,
                },
                cx,
            );
        });
        cx.run_until_parked();
        assert!(entry_state.read_with(cx, |state, _| state.is_tool_call_expanded(&tool_id)));
        assert!(
            cx.debug_bounds(failure_selector).is_some(),
            "expected rendered header metadata: {failure_selector}",
        );
        assert!(cx.debug_bounds("ICON-Stop").is_none());
    }
}

#[gpui::test]
async fn test_acp_owned_terminal_tool_card_is_interactive(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let terminal_id = acp_v1::TerminalId::new("acp-owned-terminal");
    let tool_id = acp_v2::ToolCallId::new("acp-owned-tool");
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
    assert!(!lower_terminal.read_with(cx, |terminal, _| terminal.is_pty()));

    let acp_terminal = thread.update(cx, |thread, cx| {
        let acp_terminal = thread.register_terminal_created(
            acp_v2::TerminalId::new(terminal_id.0.clone()),
            "client-owned command".into(),
            None,
            None,
            lower_terminal.clone(),
            cx,
        );
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new(
                        acp_v1::ToolCallId::new(tool_id.0.clone()),
                        "client-owned command",
                    )
                    .kind(acp_v1::ToolKind::Execute)
                    .status(acp_v1::ToolCallStatus::InProgress)
                    .content(vec![acp_v1::ToolCallContent::Terminal(
                        acp_v1::Terminal::new(terminal_id),
                    )]),
                ),
                cx,
            )
            .expect("terminal tool call");
        acp_terminal
    });
    assert!(
        acp_terminal.read_with(cx, |terminal, _| terminal.is_process_backed()),
        "registration ownership, not the lower renderer's PTY, marks this terminal process-backed",
    );

    cx.run_until_parked();
    let entry_state = thread_view.read_with(cx, |view, _| view.entry_view_state.clone());
    entry_state.update(cx, |state, cx| {
        state.expand_tool_call(tool_id);
        cx.notify();
    });
    let terminal_view = entry_state.read_with(cx, |state, _| {
        state
            .entry(0)
            .and_then(|entry| entry.terminal(&acp_terminal))
            .expect("terminal tool card should contain a terminal view")
    });
    assert!(!terminal_view.read_with(cx, |view, _| view.is_read_only()));

    lower_terminal.update(cx, |terminal, _| {
        assert!(terminal.take_input_log().is_empty());
    });
    terminal_view.update_in(cx, |view, window, cx| {
        window.focus(&view.focus_handle(cx), cx);
    });
    cx.simulate_keystrokes("a");
    assert_eq!(
        lower_terminal.update(cx, |terminal, _| terminal.take_input_log()),
        vec![b"a".to_vec()],
    );
}
