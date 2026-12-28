use super::*;

/// Tests that rewinding properly cleans up terminals that were created after
/// the message being rewound to.
///
/// Reproduces issue #35142: When the thread is rewound, any terminal processes
/// that were started after that message should be terminated.
#[gpui::test]
async fn test_rewind_kills_terminal(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    // Send first user message
    cx.update(|cx| {
        thread.update(cx, |thread, cx| {
            thread.send(vec!["first message".into()], cx)
        })
    })
    .await
    .unwrap();

    // Send second message - we'll rewind to this one
    cx.update(|cx| {
        thread.update(cx, |thread, cx| {
            thread.send(vec!["second message".into()], cx)
        })
    })
    .await
    .unwrap();

    // Create 2 terminals BEFORE the second message that have completed running
    let terminal_id_1 = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());
    let mock_terminal_1 = cx.new(|cx| {
        let builder = ::terminal::TerminalBuilder::new_display_only(
            ::terminal::terminal_settings::CursorShape::default(),
            ::terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            PathStyle::local(),
        );
        builder.subscribe(cx)
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Created {
                terminal_id: terminal_id_1.clone(),
                label: "echo 'first'".to_string(),
                cwd: Some(PathBuf::from("/test")),
                output_byte_limit: None,
                terminal: mock_terminal_1.clone(),
            },
            cx,
        );
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id_1.clone(),
                data: b"first\n".to_vec(),
            },
            cx,
        );
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id_1.clone(),
                status: acp_v1::TerminalExitStatus::new().exit_code(0),
            },
            cx,
        );
    });

    let terminal_id_2 = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());
    let mock_terminal_2 = cx.new(|cx| {
        let builder = ::terminal::TerminalBuilder::new_display_only(
            ::terminal::terminal_settings::CursorShape::default(),
            ::terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            PathStyle::local(),
        );
        builder.subscribe(cx)
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Created {
                terminal_id: terminal_id_2.clone(),
                label: "echo 'second'".to_string(),
                cwd: Some(PathBuf::from("/test")),
                output_byte_limit: None,
                terminal: mock_terminal_2.clone(),
            },
            cx,
        );
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id_2.clone(),
                data: b"second\n".to_vec(),
            },
            cx,
        );
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id_2.clone(),
                status: acp_v1::TerminalExitStatus::new().exit_code(0),
            },
            cx,
        );
    });

    // Get the second message ID to rewind to
    let second_message_id = thread.read_with(cx, |thread, _| {
        // At this point we have:
        // - Index 0: First user message
        // - Index 1: Second user message
        // No assistant responses because FakeAgentConnection just returns EndTurn
        let AgentThreadEntry::UserMessage(message) = &thread.entries[1] else {
            panic!("expected user message at index 1");
        };
        message.client_id.clone().unwrap()
    });

    // Create a terminal AFTER the message we'll rewind to.
    // This simulates the AI agent starting a long-running terminal command.
    let terminal_id = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());
    let mock_terminal = cx.new(|cx| {
        let builder = ::terminal::TerminalBuilder::new_display_only(
            ::terminal::terminal_settings::CursorShape::default(),
            ::terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            PathStyle::local(),
        );
        builder.subscribe(cx)
    });

    // Register the terminal as created
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Created {
                terminal_id: terminal_id.clone(),
                label: "sleep 1000".to_string(),
                cwd: Some(PathBuf::from("/test")),
                output_byte_limit: None,
                terminal: mock_terminal.clone(),
            },
            cx,
        );
    });

    // Simulate the terminal producing output (still running)
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: b"terminal is running...\n".to_vec(),
            },
            cx,
        );
    });

    // Create a tool call entry that references this terminal
    // This represents the agent requesting a terminal command
    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new("terminal-tool-1", "Running command")
                        .kind(acp_v1::ToolKind::Execute)
                        .status(acp_v1::ToolCallStatus::InProgress)
                        .content(vec![acp_v1::ToolCallContent::Terminal(
                            acp_v1::Terminal::new(terminal_id.clone()),
                        )])
                        .raw_input(serde_json::json!({"command": "sleep 1000", "cd": "/test"})),
                ),
                cx,
            )
            .unwrap();
    });

    let terminal_id = acp_v2::TerminalId::new(terminal_id.0);
    let terminal_id_1 = acp_v2::TerminalId::new(terminal_id_1.0);
    let terminal_id_2 = acp_v2::TerminalId::new(terminal_id_2.0);
    // Verify terminal exists and is in the thread
    let terminal_exists_before =
        thread.read_with(cx, |thread, _| thread.terminals.contains_key(&terminal_id));
    assert!(
        terminal_exists_before,
        "Terminal should exist before rewind"
    );

    // Verify the terminal's underlying task is still running (not completed)
    let terminal_running_before = thread.read_with(cx, |thread, _cx| {
        let terminal_entity = thread.terminals.get(&terminal_id).unwrap();
        terminal_entity.read_with(cx, |term, _cx| {
            term.output().is_none() // output is None means it's still running
        })
    });
    assert!(
        terminal_running_before,
        "Terminal should be running before rewind"
    );

    // Verify we have the expected entries before restore
    let entry_count_before = thread.read_with(cx, |thread, _| thread.entries.len());
    assert!(
        entry_count_before > 1,
        "Should have multiple entries before rewind"
    );

    // Rewinding to the second message should remove the terminal that was
    // created after that point.
    thread
        .update(cx, |thread, cx| thread.rewind(second_message_id, cx))
        .await
        .unwrap();

    // Verify the entries were truncated (rewinding to index 1 truncates at 1, keeping only index 0)
    let entry_count = thread.read_with(cx, |thread, _| thread.entries.len());
    assert_eq!(
        entry_count, 1,
        "Should have 1 entry after rewind (only the first user message)"
    );

    // Verify the 2 completed terminals from before the second message still exist
    let terminal_1_exists = thread.read_with(cx, |thread, _| {
        thread.terminals.contains_key(&terminal_id_1)
    });
    assert!(
        terminal_1_exists,
        "Terminal 1 (from before the second message) should still exist"
    );

    let terminal_2_exists = thread.read_with(cx, |thread, _| {
        thread.terminals.contains_key(&terminal_id_2)
    });
    assert!(
        terminal_2_exists,
        "Terminal 2 (from before the second message) should still exist"
    );

    // Verify they're still in completed state
    let terminal_1_completed = thread.read_with(cx, |thread, _cx| {
        let terminal_entity = thread.terminals.get(&terminal_id_1).unwrap();
        terminal_entity.read_with(cx, |term, _cx| term.output().is_some())
    });
    assert!(terminal_1_completed, "Terminal 1 should still be completed");

    let terminal_2_completed = thread.read_with(cx, |thread, _cx| {
        let terminal_entity = thread.terminals.get(&terminal_id_2).unwrap();
        terminal_entity.read_with(cx, |term, _cx| term.output().is_some())
    });
    assert!(terminal_2_completed, "Terminal 2 should still be completed");

    // Verify the running terminal (created after the second message) was removed
    let terminal_3_exists =
        thread.read_with(cx, |thread, _| thread.terminals.contains_key(&terminal_id));
    assert!(
        !terminal_3_exists,
        "Terminal 3 (created after the second message) should have been removed"
    );

    // Verify total count is 2 (the two from before the second message)
    let terminal_count = thread.read_with(cx, |thread, _| thread.terminals.len());
    assert_eq!(
        terminal_count, 2,
        "Should have exactly 2 terminals (the completed ones from before the second message)"
    );
}
