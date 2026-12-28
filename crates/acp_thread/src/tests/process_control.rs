use super::*;

/// Test that killing a terminal via Terminal::kill properly:
/// 1. Causes wait_for_exit to complete (doesn't hang forever)
/// 2. The underlying terminal still has the output that was written before the kill
///
/// This test verifies that the fix to kill_active_task (which now also kills
/// the shell process in addition to the foreground process) properly allows
/// wait_for_exit to complete instead of hanging indefinitely.
#[cfg(unix)]
#[gpui::test]
async fn test_terminal_kill_allows_wait_for_exit_to_complete(cx: &mut gpui::TestAppContext) {
    assert_process_terminal_can_stop(false, cx).await;
}

#[cfg(unix)]
#[gpui::test]
async fn test_headless_terminal_retains_process_control(cx: &mut gpui::TestAppContext) {
    assert_process_terminal_can_stop(true, cx).await;
}

#[cfg(unix)]
async fn assert_process_terminal_can_stop(headless: bool, cx: &mut gpui::TestAppContext) {
    use std::collections::HashMap;
    use task::Shell;
    use util::shell_builder::ShellBuilder;

    init_test(cx);
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(::terminal::HeadlessTerminal(headless)));

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(
                project.clone(),
                PathList::new(&[Path::new(path!("/test"))]),
                cx,
            )
        })
        .await
        .unwrap();

    let terminal_id = acp_v2::TerminalId::new(uuid::Uuid::new_v4().to_string());

    // We use printf instead of echo and chain with && sleep to ensure proper execution
    let (program, args) = ShellBuilder::new(&Shell::System, false).build(
        Some("printf 'output_before_kill\\n' && sleep 60".to_owned()),
        &[],
    );
    let terminal_mode = ::terminal::TerminalMode::task(task::SpawnInTerminal {
        command: Some(program.clone()),
        args: args.clone(),
        ..Default::default()
    });

    let builder = cx
        .update(|cx| {
            ::terminal::TerminalBuilder::new(
                None,
                terminal_mode,
                task::Shell::WithArguments {
                    program,
                    args,
                    title_override: None,
                },
                HashMap::default(),
                ::terminal::terminal_settings::CursorShape::default(),
                ::terminal::terminal_settings::AlternateScroll::On,
                None,
                vec![],
                Duration::ZERO,
                false,
                0,
                cx,
                vec![],
                PathStyle::local(),
            )
        })
        .await
        .unwrap();

    let lower_terminal = cx.new(|cx| builder.subscribe(cx));
    assert_eq!(
        lower_terminal.read_with(cx, |terminal, _| terminal.is_pty()),
        !headless
    );

    // Create the acp_thread Terminal wrapper
    thread.update(cx, |thread, cx| {
        let terminal = thread.register_terminal_created(
            terminal_id.clone(),
            "printf output_before_kill && sleep 60".to_string(),
            None,
            None,
            lower_terminal.clone(),
            cx,
        );
        assert!(terminal.read(cx).is_process_backed());
        let tool_id = acp_v2::ToolCallId::new("native-process-tool");
        thread
            .upsert_local_tool_call(
                acp_v2::ToolCallUpdate::new(tool_id.clone())
                    .title("Native process")
                    .kind(acp_v2::ToolKind::Execute)
                    .content(vec![acp_v2::ToolCallContent::Terminal(
                        acp_v2::Terminal::new(terminal_id.clone()),
                    )]),
                cx,
            )
            .expect("native reference uses the registered process terminal");
        let (_, call) = thread.tool_call(&tool_id).expect("native tool");
        assert_eq!(call.terminals().next(), Some(&terminal));
        assert_eq!(thread.terminals.len(), 1);
        thread
            .update_tool_call(
                acp_v2::ToolCallUpdate::new(tool_id).title("Updated native command"),
                cx,
            )
            .expect("v2 title update changes the client-managed command label");
        assert_eq!(
            terminal.read(cx).command().read(cx).source().as_ref(),
            "```\nUpdated native command\n```"
        );
    });

    // Poll until the printf command produces output, rather than using a
    // fixed sleep which is flaky on loaded machines.
    if !headless {
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let has_output = thread.read_with(cx, |thread, cx| {
                let term = thread
                    .terminals
                    .get(&terminal_id)
                    .expect("terminal not found");
                let content = term.read(cx).inner().read(cx).get_content();
                content.contains("output_before_kill")
            });
            if has_output {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "Timed out waiting for printf output to appear in terminal",
            );
            cx.executor().timer(Duration::from_millis(50)).await;
        }
    }

    // Get the acp_thread Terminal and kill it
    let killed_at = std::time::Instant::now();
    let wait_for_exit = thread.update(cx, |thread, cx| {
        let term = thread.terminals.get(&terminal_id).unwrap();
        let wait_for_exit = term.read(cx).wait_for_exit().expect("process terminal");
        term.update(cx, |term, cx| {
            assert!(term.output().is_none(), "the process must still be running");
            if headless {
                term.stop_by_user(cx);
                assert!(term.was_stopped_by_user());
            } else {
                term.kill(cx);
            }
        });
        wait_for_exit
    });

    // KEY ASSERTION: wait_for_exit should complete within a reasonable time (not hang).
    // Before the fix to kill_active_task, this would hang forever because
    // only the foreground process was killed, not the shell, so the PTY
    // child never exited and wait_for_completed_task never completed.
    let exit_result = futures::select! {
        result = futures::FutureExt::fuse(wait_for_exit) => Some(result),
        _ = futures::FutureExt::fuse(cx.background_executor.timer(Duration::from_secs(5))) => None,
    };

    assert!(
        exit_result.is_some(),
        "wait_for_exit should complete after kill, but it timed out. \
            This indicates kill_active_task is not properly killing the shell process."
    );
    assert!(
        killed_at.elapsed() < Duration::from_secs(5),
        "the process must stop without waiting for its natural exit",
    );

    // Give the system a chance to process any pending updates
    cx.run_until_parked();

    if !headless {
        // Verify that the underlying terminal still has the output that was
        // written before the kill. This verifies that killing doesn't lose output.
        let inner_content = thread.read_with(cx, |thread, cx| {
            let term = thread.terminals.get(&terminal_id).unwrap();
            term.read(cx).inner().read(cx).get_content()
        });

        assert!(
            inner_content.contains("output_before_kill"),
            "Underlying terminal should contain output from before kill, got: {}",
            inner_content
        );
    }
}
