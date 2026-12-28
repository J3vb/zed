use super::*;

#[gpui::test]
async fn test_terminal_output_buffered_before_created_renders(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(
                project,
                PathList::new(&[std::path::Path::new(path!("/test"))]),
                cx,
            )
        })
        .await
        .unwrap();

    let terminal_id = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());

    // Send Output BEFORE Created - should be buffered by acp_thread
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: b"hello buffered".to_vec(),
            },
            cx,
        );
    });

    // Create a display-only terminal and then send Created
    let lower = cx.new(|cx| {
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
                terminal_id: terminal_id.clone(),
                label: "Buffered Test".to_string(),
                cwd: None,
                output_byte_limit: None,
                terminal: lower.clone(),
            },
            cx,
        );
    });

    // After Created, buffered Output should have been flushed into the renderer
    let content = thread.read_with(cx, |thread, cx| {
        let term = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .unwrap();
        term.read_with(cx, |t, cx| t.inner().read(cx).get_content())
    });

    assert!(
        content.contains("hello buffered"),
        "expected buffered output to render, got: {content}"
    );
}

#[gpui::test]
async fn test_terminal_exit_preserves_visible_scrollback(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(
                project,
                PathList::new(&[std::path::Path::new(path!("/test"))]),
                cx,
            )
        })
        .await
        .unwrap();

    let terminal_id = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());
    let lower = cx.new(|cx| {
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
                terminal_id: terminal_id.clone(),
                label: "Buffered Test".to_string(),
                cwd: None,
                output_byte_limit: None,
                terminal: lower.clone(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        let terminal = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .expect("display terminal");
        terminal.update(cx, |terminal, cx| {
            assert!(!terminal.is_process_backed());
            assert!(terminal.wait_for_exit().is_err());
            terminal.stop_by_user(cx);
            assert!(!terminal.was_stopped_by_user());
            assert!(
                terminal.output().is_none(),
                "a display terminal must wait for the provider's exit event",
            );
        });
    });

    let mut output = String::new();
    for line in 0..15_000 {
        output.push_str(&format!("line {line}\n"));
    }

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: output.into_bytes(),
            },
            cx,
        );
    });
    cx.run_until_parked();
    thread.read_with(cx, |thread, cx| {
        let terminal = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .expect("display terminal");
        let output = terminal.read(cx).current_output(cx);
        assert!(output.output.contains("line 14999"));
        assert!(output.exit_status.is_none());
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id.clone(),
                status: acp_v1::TerminalExitStatus::new().exit_code(7),
            },
            cx,
        );
    });
    cx.run_until_parked();

    let content = thread.read_with(cx, |thread, cx| {
        let term = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .unwrap();
        let output = term.read(cx).current_output(cx);
        assert_eq!(
            output.exit_status.and_then(|status| status.exit_code),
            Some(7)
        );
        assert!(output.output.contains("line 14999"));
        term.read_with(cx, |term, cx| term.inner().read(cx).get_content())
    });

    assert!(
        content.contains("line 14999"),
        "expected output to remain visible after terminal exit, got: {content}"
    );

    let terminal = thread.read_with(cx, |thread, _| {
        thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .expect("display terminal")
    });
    let ended_at = terminal.read_with(cx, |terminal, _| {
        terminal.output().expect("completed output").ended_at
    });
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Created {
                terminal_id: terminal_id.clone(),
                label: "Duplicate".to_string(),
                cwd: None,
                output_byte_limit: None,
                terminal: lower.clone(),
            },
            cx,
        );
        assert_eq!(
            thread
                .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
                .expect("terminal")
                .entity_id(),
            terminal.entity_id(),
        );
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id.clone(),
                status: acp_v1::TerminalExitStatus::new().signal("SIGTERM"),
            },
            cx,
        );
    });
    terminal.read_with(cx, |terminal, _| {
        let output = terminal.output().expect("completed output");
        assert_eq!(output.ended_at, ended_at);
        assert_eq!(output.exit_status.exit_code, Some(7));
        assert_eq!(output.exit_status.signal, None);
        assert_eq!(output.content, content);
    });

    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id,
                data: b"late output\n".to_vec(),
            },
            cx,
        );
    });
    terminal.read_with(cx, |terminal, cx| {
        let output = terminal.output().expect("completed output");
        assert_eq!(output.ended_at, ended_at);
        assert_eq!(output.exit_status.exit_code, Some(7));
        assert_eq!(output.exit_status.signal, None);
        assert!(output.content.contains("late output"));
        assert_eq!(output.content, lower.read(cx).get_content());
        assert_eq!(output.original_content_len, output.content.len());
        assert_eq!(output.content_line_count, lower.read(cx).total_lines());
    });
}

#[gpui::test]
async fn test_terminal_output_and_exit_buffered_before_created(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(
                project,
                PathList::new(&[std::path::Path::new(path!("/test"))]),
                cx,
            )
        })
        .await
        .unwrap();

    let terminal_id = acp_v1::TerminalId::new(uuid::Uuid::new_v4().to_string());

    // Send Output BEFORE Created
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: b"pre-exit data".to_vec(),
            },
            cx,
        );
    });

    // Send Exit BEFORE Created
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id.clone(),
                status: acp_v1::TerminalExitStatus::new().signal("SIGTERM"),
            },
            cx,
        );
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id.clone(),
                status: acp_v1::TerminalExitStatus::new().exit_code(0),
            },
            cx,
        );
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: b"\nlate output".to_vec(),
            },
            cx,
        );
    });

    // Now create a display-only lower-level terminal and send Created
    let lower = cx.new(|cx| {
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
                terminal_id: terminal_id.clone(),
                label: "Buffered Exit Test".to_string(),
                cwd: None,
                output_byte_limit: None,
                terminal: lower.clone(),
            },
            cx,
        );
    });

    // Output should be present after Created (flushed from buffer)
    let content = thread.read_with(cx, |thread, cx| {
        let term = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .unwrap();
        let output = term.read(cx).current_output(cx);
        let exit_status = output.exit_status.expect("buffered exit status");
        assert_eq!(exit_status.signal.as_deref(), Some("SIGTERM"));
        assert_eq!(exit_status.exit_code, None);
        assert!(output.output.contains("pre-exit data"));
        assert!(output.output.contains("late output"));
        term.read_with(cx, |t, cx| t.inner().read(cx).get_content())
    });

    assert!(
        content.contains("pre-exit data"),
        "expected pre-exit data to render, got: {content}"
    );
}
