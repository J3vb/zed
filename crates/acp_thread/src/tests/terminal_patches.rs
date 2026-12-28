use super::*;

#[gpui::test]
async fn test_v2_terminal_output_starts_lines_at_column_zero(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let terminal_id = acp_v2::TerminalId::new("piped-terminal");
    thread
        .update(cx, |thread, cx| {
            thread.upsert_display_terminal(
                terminal_id.clone(),
                DisplayTerminalPatch {
                    output: MaybeUndefined::Value(DisplayTerminalOutput {
                        data: b"snapshot one\nsnapshot two\n".to_vec(),
                        meta: None,
                    }),
                    ..Default::default()
                },
                cx,
            )?;
            thread.append_display_terminal_output(terminal_id.clone(), b"chunk one\n", cx)?;
            thread.append_display_terminal_output(terminal_id.clone(), b"split crlf\r", cx)?;
            thread.append_display_terminal_output(terminal_id.clone(), b"\nlast", cx)
        })
        .expect("snapshot and chunks");
    let terminal = thread.read_with(cx, |thread, _| {
        thread.terminal(terminal_id.clone()).expect("terminal")
    });
    terminal.read_with(cx, |terminal, cx| {
        assert_eq!(
            terminal.inner().read(cx).get_content().trim_end(),
            "snapshot one\nsnapshot two\nchunk one\nsplit crlf\nlast"
        );
    });
}

#[gpui::test]
async fn test_v2_terminal_patch_tristate_metadata_and_output_ordering(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let terminal_id = acp_v2::TerminalId::new("snapshot-terminal");
    let lookup_id = terminal_id.clone();
    let terminal_meta = acp_v2::Meta::from_iter([("terminal".into(), 1.into())]);
    let output_meta = acp_v2::Meta::from_iter([("output".into(), 2.into())]);
    let status_meta = acp_v2::Meta::from_iter([("exit".into(), 3.into())]);
    thread
        .update(cx, |thread, cx| {
            thread.upsert_display_terminal(
                terminal_id.clone(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    command: MaybeUndefined::Value("first command".into()),
                    cwd: MaybeUndefined::Value(acp_v2::AbsolutePath::new(PathBuf::from(path!(
                        "/work"
                    )))),
                    meta: MaybeUndefined::Value(terminal_meta.clone()),
                    output: MaybeUndefined::Value(DisplayTerminalOutput {
                        data: b"old line\r\n".to_vec(),
                        meta: Some(output_meta.clone()),
                    }),
                    exit_status: MaybeUndefined::Value(
                        acp_v2::TerminalExitStatus::new()
                            .exit_code(7)
                            .meta(status_meta.clone()),
                    ),
                },
                cx,
            )
        })
        .expect("initial snapshot");
    let terminal = thread.read_with(cx, |thread, _| {
        thread.terminal(lookup_id.clone()).expect("terminal")
    });
    let ended_at = terminal.read_with(cx, |terminal, _| {
        let state = terminal.display_state().expect("display");
        assert_eq!(state.meta.as_ref(), Some(&terminal_meta));
        assert_eq!(state.output_meta.as_ref(), Some(&output_meta));
        let output = terminal.output().expect("completed");
        assert_eq!(output.exit_status.exit_code, Some(7));
        assert_eq!(output.exit_status.meta.as_ref(), Some(&status_meta));
        output.ended_at
    });
    thread
        .update(cx, |thread, cx| {
            thread.upsert_display_terminal(
                terminal_id.clone(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    output: MaybeUndefined::Value(DisplayTerminalOutput {
                        data: b"new line\r\n".to_vec(),
                        meta: None,
                    }),
                    ..Default::default()
                },
                cx,
            )?;
            thread.append_display_terminal_output(terminal_id.clone(), b"appended\r\n", cx)?;
            thread.upsert_display_terminal(
                terminal_id.clone(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    exit_status: MaybeUndefined::Value(acp_v2::TerminalExitStatus::new()),
                    ..Default::default()
                },
                cx,
            )
        })
        .expect("replacement, append, and exit correction");
    terminal.read_with(cx, |terminal, cx| {
        let state = terminal.display_state().expect("display state");
        assert_eq!(state.command(), Some("first command"));
        assert_eq!(
            terminal.working_dir().as_deref(),
            Some(Path::new(path!("/work")))
        );
        assert_eq!(state.meta.as_ref(), Some(&terminal_meta));
        assert_eq!(state.output_meta, None);
        let output = terminal.output().expect("completed");
        assert_eq!(output.ended_at, ended_at);
        assert_eq!(output.exit_status.exit_code, None);
        assert_eq!(output.exit_status.signal, None);
        assert_eq!(output.exit_status.meta, None);
        assert!(output.content.contains("new line\nappended"));
        assert!(!output.content.contains("old line"));
        assert_eq!(output.content, terminal.inner().read(cx).get_content());
    });
    thread
        .update(cx, |thread, cx| {
            thread.on_terminal_provider_event(
                TerminalProviderEvent::Exit {
                    terminal_id: acp_v1::TerminalId::new(lookup_id.0.clone()),
                    status: acp_v1::TerminalExitStatus::new().exit_code(5),
                },
                cx,
            );
            thread.upsert_display_terminal(
                terminal_id.clone(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    output: MaybeUndefined::Null,
                    exit_status: MaybeUndefined::Null,
                    ..Default::default()
                },
                cx,
            )?;
            thread.on_terminal_provider_event(
                TerminalProviderEvent::Exit {
                    terminal_id: acp_v1::TerminalId::new(lookup_id.0.clone()),
                    status: acp_v1::TerminalExitStatus::new().exit_code(6),
                },
                cx,
            );
            anyhow::Ok(())
        })
        .expect("clear snapshot and completion");
    terminal.read_with(cx, |terminal, cx| {
        assert!(terminal.output().is_none());
        assert!(terminal.inner().read(cx).get_content().trim().is_empty());
        assert!(
            terminal
                .display_state()
                .expect("display")
                .output_meta
                .is_none()
        );
        assert_eq!(
            terminal.display_state().expect("display").meta.as_ref(),
            Some(&terminal_meta)
        );
    });
    thread
        .update(cx, |thread, cx| {
            thread.append_display_terminal_output(terminal_id.clone(), b"fresh\n", cx)?;
            thread.upsert_display_terminal(terminal_id.clone(), DisplayTerminalPatch::default(), cx)
        })
        .expect("append and undefined patch");
    terminal.read_with(cx, |terminal, cx| {
        assert!(terminal.output().is_none());
        assert!(terminal.inner().read(cx).get_content().contains("fresh"));
        assert_eq!(
            terminal.command().read(cx).source(),
            "```\nfirst command\n```"
        );
    });
    thread
        .update(cx, |thread, cx| {
            thread.upsert_display_terminal(
                terminal_id,
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    command: MaybeUndefined::Null,
                    cwd: MaybeUndefined::Null,
                    meta: MaybeUndefined::Null,
                    ..Default::default()
                },
                cx,
            )
        })
        .expect("clear metadata without changing output");
    terminal.read_with(cx, |terminal, cx| {
        let state = terminal.display_state().expect("display");
        assert!(state.command().is_none());
        assert!(state.meta.is_none());
        assert!(terminal.working_dir().is_none());
        assert!(terminal.inner().read(cx).get_content().contains("fresh"));
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.terminal(lookup_id).expect("terminal").entity_id(),
            terminal.entity_id()
        );
    });
}

#[gpui::test]
async fn test_v2_terminal_updates_reject_client_owned_headless_terminal(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let terminal_id = acp_v2::TerminalId::new("native-terminal");
    let lower = cx.new(|cx| {
        ::terminal::TerminalBuilder::new_display_only(
            ::terminal::terminal_settings::CursorShape::default(),
            ::terminal::terminal_settings::AlternateScroll::On,
            None,
            0,
            cx.background_executor(),
            PathStyle::local(),
        )
        .subscribe(cx)
    });
    let terminal = thread.update(cx, |thread, cx| {
        thread.register_terminal_created(
            terminal_id.clone(),
            "native command".into(),
            None,
            None,
            lower.clone(),
            cx,
        )
    });
    assert!(terminal.read_with(cx, |terminal, _| terminal.is_process_backed()));
    assert!(!lower.read_with(cx, |lower, _| lower.is_pty()));
    let before = lower.read_with(cx, |lower, _| lower.get_content());
    thread.update(cx, |thread, cx| {
        assert!(
            thread
                .upsert_display_terminal(
                    acp_v2::TerminalId::new("native-terminal"),
                    DisplayTerminalPatch {
                        capabilities: Default::default(),
                        command: MaybeUndefined::Value("wrong command".into()),
                        output: MaybeUndefined::Null,
                        exit_status: MaybeUndefined::Value(acp_v2::TerminalExitStatus::new()),
                        ..Default::default()
                    },
                    cx,
                )
                .is_err()
        );
        assert!(
            thread
                .append_display_terminal_output(
                    acp_v2::TerminalId::new("native-terminal"),
                    b"wrong output\n",
                    cx
                )
                .is_err()
        );
        assert_eq!(
            thread
                .terminal(terminal_id)
                .expect("native terminal")
                .entity_id(),
            terminal.entity_id()
        );
    });
    terminal.read_with(cx, |terminal, cx| {
        assert!(terminal.display_state().is_none());
        assert_eq!(
            terminal.command().read(cx).source(),
            "```\nnative command\n```"
        );
        assert!(terminal.output().is_none());
        assert_eq!(lower.read(cx).get_content(), before);
    });
}
