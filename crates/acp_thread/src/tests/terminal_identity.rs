use super::*;

#[gpui::test]
async fn test_v2_terminal_reference_and_output_share_display_identity(cx: &mut TestAppContext) {
    init_test(cx);
    for reference_first in [true, false] {
        let thread = new_test_thread(cx).await;
        let terminal_id = acp_v2::TerminalId::new("shared-terminal");
        let lookup_id = terminal_id.clone();
        let tool_id = acp_v2::ToolCallId::new("terminal-tool");
        let reference = acp_v2::ToolCallUpdate::new("terminal-tool")
            .title("Tool caption")
            .kind(acp_v2::ToolKind::Execute)
            .content(vec![acp_v2::ToolCallContent::Terminal(
                acp_v2::Terminal::new(terminal_id.clone()),
            )]);
        if reference_first {
            thread
                .update(cx, |thread, cx| {
                    thread.upsert_wire_tool_call(reference.clone(), cx)
                })
                .expect("reference creates a placeholder");
        } else {
            thread
                .update(cx, |thread, cx| {
                    thread.append_display_terminal_output(terminal_id.clone(), b"early\n", cx)
                })
                .expect("output creates a display terminal");
        }
        let terminal = thread.read_with(cx, |thread, _| {
            thread
                .terminal(lookup_id.clone())
                .expect("display terminal")
        });
        let lower = terminal.read_with(cx, |terminal, _| terminal.inner().clone());
        if reference_first {
            thread
                .update(cx, |thread, cx| {
                    thread.append_display_terminal_output(terminal_id.clone(), b"early\n", cx)
                })
                .expect("append to placeholder");
        } else {
            thread
                .update(cx, |thread, cx| thread.upsert_wire_tool_call(reference, cx))
                .expect("reference existing display terminal");
        }
        thread
            .update(cx, |thread, cx| {
                thread.upsert_display_terminal(
                    terminal_id.clone(),
                    DisplayTerminalPatch {
                        capabilities: Default::default(),
                        command: MaybeUndefined::Value("actual command".into()),
                        ..Default::default()
                    },
                    cx,
                )
            })
            .expect("update display terminal");
        thread
            .update(cx, |thread, cx| {
                thread.upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("terminal-tool").title("New caption"),
                    cx,
                )
            })
            .expect("tool title is not the terminal command");
        thread.read_with(cx, |thread, cx| {
            let reused = thread.terminal(lookup_id).expect("same terminal");
            assert_eq!(reused.entity_id(), terminal.entity_id());
            assert_eq!(reused.read(cx).inner().entity_id(), lower.entity_id());
            assert_eq!(
                reused.read(cx).command().read(cx).source(),
                "```\nactual command\n```"
            );
            assert!(lower.read(cx).get_content().contains("early"));
            let (_, tool) = thread.tool_call(&tool_id).expect("tool");
            assert_eq!(tool.label.read(cx).source(), "New caption");
            assert_eq!(tool.terminals().next(), Some(&terminal));
        });
        thread
            .update(cx, |thread, cx| {
                thread.update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(tool_id.0.clone()),
                        acp_v1::ToolCallUpdateFields::new().title("Legacy caption"),
                    ),
                    cx,
                )
            })
            .expect("legacy caption update");
        terminal.read_with(cx, |terminal, cx| {
            assert_eq!(
                terminal.command().read(cx).source(),
                "```\nactual command\n```"
            );
        });
        thread
            .update(cx, |thread, cx| {
                thread.upsert_display_terminal(
                    terminal_id,
                    DisplayTerminalPatch {
                        capabilities: Default::default(),
                        command: MaybeUndefined::Null,
                        ..Default::default()
                    },
                    cx,
                )?;
                thread.update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(tool_id.0),
                        acp_v1::ToolCallUpdateFields::new().title("Another legacy caption"),
                    ),
                    cx,
                )
            })
            .expect("explicit command clear remains authoritative");
        terminal.read_with(cx, |terminal, cx| {
            assert_eq!(terminal.command().read(cx).source(), "```\nTerminal\n```");
        });
        thread
            .update(cx, |thread, cx| {
                for (id, content) in [
                    (
                        "another-tool",
                        vec![acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new(
                            "shared-terminal",
                        ))],
                    ),
                    ("unrelated-tool", Vec::new()),
                ] {
                    thread.upsert_wire_tool_call(
                        acp_v2::ToolCallUpdate::new(id).content(content),
                        cx,
                    )?;
                }
                anyhow::Ok(())
            })
            .expect("shared and unrelated tool rows");
        cx.run_until_parked();
        let updated_entries = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            cx.subscribe(&thread, {
                let updated_entries = updated_entries.clone();
                move |_, event, _| {
                    if let AcpThreadEvent::EntryUpdated(index) = event {
                        updated_entries.borrow_mut().push(*index);
                    }
                }
            })
        });
        thread
            .update(cx, |thread, cx| {
                thread.upsert_display_terminal(
                    "shared-terminal".into(),
                    DisplayTerminalPatch {
                        capabilities: Default::default(),
                        meta: MaybeUndefined::Value(acp_v2::Meta::new()),
                        ..Default::default()
                    },
                    cx,
                )
            })
            .expect("terminal metadata refresh");
        cx.run_until_parked();
        assert_eq!(&*updated_entries.borrow(), &[0, 1]);
    }
}

#[gpui::test]
async fn test_terminal_placeholder_consumes_legacy_events_in_order(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let terminal_id = acp_v1::TerminalId::new("mixed");
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Output {
                terminal_id: terminal_id.clone(),
                data: b"old\noutput".to_vec(),
            },
            cx,
        );
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: terminal_id.clone(),
                status: acp_v1::TerminalExitStatus::new().exit_code(7),
            },
            cx,
        );
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("tool").content(vec![
                    acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new("mixed")),
                ]),
                cx,
            )
            .expect("reference consumes queued legacy output");
        let terminal = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .expect("placeholder");
        let renderer = terminal.read(cx).inner().clone();
        assert!(renderer.read(cx).get_content().contains("old\noutput"));
        let ended_at = terminal.read(cx).output().expect("reported exit").ended_at;
        let meta = acp_v2::Meta::from_iter([("snapshot".into(), true.into())]);
        thread
            .upsert_display_terminal(
                "mixed".into(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    command: MaybeUndefined::Value("reported command".into()),
                    output: MaybeUndefined::Value(DisplayTerminalOutput {
                        data: b"new output".to_vec(),
                        meta: Some(meta.clone()),
                    }),
                    ..Default::default()
                },
                cx,
            )
            .expect("snapshot supersedes older bytes");
        let incoming_renderer = cx.new(|cx| {
            ::terminal::TerminalBuilder::new_display_only(
                Default::default(),
                ::terminal::terminal_settings::AlternateScroll::On,
                None,
                0,
                cx.background_executor(),
                PathStyle::local(),
            )
            .subscribe(cx)
        });
        for (label, cwd, output_limit) in [
            ("legacy command", path!("/work"), 3),
            ("ignored duplicate", path!("/ignored"), 1),
        ] {
            thread.on_terminal_provider_event(
                TerminalProviderEvent::Created {
                    terminal_id: terminal_id.clone(),
                    label: label.into(),
                    cwd: Some(PathBuf::from(cwd)),
                    output_byte_limit: Some(output_limit),
                    terminal: incoming_renderer.clone(),
                },
                cx,
            );
        }
        let reused = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0))
            .expect("hydrated terminal");
        assert_eq!(reused, terminal);
        let terminal = reused.read(cx);
        assert_eq!(terminal.inner(), &renderer);
        assert_ne!(terminal.inner(), &incoming_renderer);
        assert_eq!(
            terminal.display_state().expect("display").command(),
            Some("reported command")
        );
        assert_eq!(
            terminal
                .display_state()
                .expect("display")
                .output_meta
                .as_ref(),
            Some(&meta)
        );
        assert_eq!(
            terminal.working_dir().as_deref(),
            Some(Path::new(path!("/work")))
        );
        let output = terminal.output().expect("completion preserved");
        assert_eq!(output.ended_at, ended_at);
        assert_eq!(output.exit_status.exit_code, Some(7));
        assert_eq!(output.content, "new");
        assert!(!renderer.read(cx).get_content().contains("old"));
        assert!(thread.pending_terminal_output.is_empty());
        assert!(thread.pending_terminal_exit.is_empty());
        thread
            .upsert_display_terminal(
                "mixed".into(),
                DisplayTerminalPatch {
                    capabilities: Default::default(),
                    exit_status: MaybeUndefined::Null,
                    ..Default::default()
                },
                cx,
            )
            .expect("clear completion");
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Exit {
                terminal_id: acp_v1::TerminalId::new("mixed"),
                status: acp_v1::TerminalExitStatus::new().exit_code(0),
            },
            cx,
        );
        assert!(
            reused.read(cx).output().is_none(),
            "duplicate legacy exit must not restore completion"
        );
    });
}
