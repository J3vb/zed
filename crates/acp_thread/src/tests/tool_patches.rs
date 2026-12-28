use super::*;

#[gpui::test]
fn test_tool_patch_reuses_text_and_diff_views_but_updates_changed_paths(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let terminals = HashMap::default();
        let content = vec![
            "output".into(),
            acp_v1::ToolCallContent::Diff(
                acp_v1::Diff::new("first.rs", "new text").old_text("old text"),
            ),
        ];
        let mut call = ToolCall::from_acp(
            acp_v1::ToolCall::new("tool", "Read")
                .content(content.clone())
                .raw_input(json!("input"))
                .raw_output(json!("raw fallback")),
            Some(ToolCallStatus::InProgress),
            languages.clone(),
            &terminals,
            cx,
        )
        .expect("tool");
        let [
            ToolCallContent::ContentBlock { block, .. },
            ToolCallContent::LegacyDiff { diff, .. },
        ] = call.content()
        else {
            panic!("text and diff");
        };
        let output = block.markdown().expect("output").clone();
        let diff = diff.clone();
        let input = call.raw_input_markdown.clone().expect("input");
        for text in ["input", "input appended", "replacement", ""] {
            call.apply_patch(
                ToolCallPatch::legacy(
                    acp_v1::ToolCallUpdateFields::new()
                        .content(content.clone())
                        .raw_input(json!(text)),
                    None,
                ),
                languages.clone(),
                ToolTerminalResolver::registered(&terminals),
                cx,
            )
            .expect("update snapshots");
            assert_eq!(call.raw_input_markdown.as_ref(), Some(&input));
            assert_eq!(input.read(cx).source(), text);
            assert_eq!(call.diffs().next(), Some(&diff));
            let ToolCallContent::ContentBlock { block, .. } = &call.content()[0] else {
                panic!("text content");
            };
            assert_eq!(block.markdown(), Some(&output));
        }
        call.apply_patch(
            ToolCallPatch::legacy(
                acp_v1::ToolCallUpdateFields::new().content(vec![
                    "output".into(),
                    acp_v1::ToolCallContent::Diff(
                        acp_v1::Diff::new("second.rs", "new text").old_text("old text"),
                    ),
                ]),
                None,
            ),
            languages.clone(),
            ToolTerminalResolver::registered(&terminals),
            cx,
        )
        .expect("same diff text at another path");
        let changed = call.diffs().next().expect("new diff");
        assert_ne!(changed, &diff);
        assert_eq!(changed.read(cx).file_path(cx).as_deref(), Some("second.rs"));
        assert_eq!(diff.read(cx).file_path(cx).as_deref(), Some("first.rs"));

        call.apply_patch(
            ToolCallPatch::legacy(
                acp_v1::ToolCallUpdateFields::new()
                    .content(Vec::new())
                    .raw_input(serde_json::Value::Null),
                None,
            ),
            languages.clone(),
            ToolTerminalResolver::registered(&terminals),
            cx,
        )
        .expect("clear structured content and render a typed null input");
        assert!(call.raw_input_markdown.is_none());
        assert_eq!(call.raw_input, Some(serde_json::Value::Null));
        assert_eq!(call.content().len(), 1);
        assert_eq!(call.content()[0].to_markdown(cx), "raw fallback");
        assert!(
            call.apply_patch(
                ToolCallPatch::legacy(
                    acp_v1::ToolCallUpdateFields::new().content(vec![
                        "partial output".into(),
                        acp_v1::ToolCallContent::Terminal(acp_v1::Terminal::new("missing")),
                    ]),
                    None,
                ),
                languages,
                ToolTerminalResolver::registered(&terminals),
                cx,
            )
            .is_err()
        );
        assert!(call.structured_content.is_empty());
        assert_eq!(call.content().len(), 1);
        assert_eq!(call.content()[0].to_markdown(cx), "raw fallback");
    });
}

#[gpui::test]
async fn test_tool_patch_retries_creation_and_does_not_relabel_terminal_on_error(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let id = acp_v2::ToolCallId::new("tool");
    let terminal_id = acp_v1::TerminalId::new("terminal");
    let initial = acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Tool caption")
        .kind(acp_v1::ToolKind::Execute)
        .content(vec![acp_v1::ToolCallContent::Terminal(
            acp_v1::Terminal::new(terminal_id.clone()),
        )]);
    thread.update(cx, |thread, cx| {
        assert!(thread.upsert_tool_call(initial.clone(), cx).is_err());
        assert!(thread.entries().is_empty());
    });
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
    thread.update(cx, |thread, cx| {
        thread.on_terminal_provider_event(
            TerminalProviderEvent::Created {
                terminal_id: terminal_id.clone(),
                label: "original command".into(),
                cwd: None,
                output_byte_limit: None,
                terminal: lower,
            },
            cx,
        );
        thread
            .upsert_tool_call(initial, cx)
            .expect("retry after terminal arrives");
        let terminal = thread
            .terminal(acp_v2::TerminalId::new(terminal_id.0.clone()))
            .expect("terminal");
        let command = terminal.read(cx).command().clone();
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.terminals().next(), Some(&terminal));
        assert_eq!(thread.entries().len(), 1);
        assert!(
            thread
                .update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(id.0.clone()),
                        acp_v1::ToolCallUpdateFields::new()
                            .title("changed command")
                            .content(vec![
                                acp_v1::ToolCallContent::Terminal(acp_v1::Terminal::new(
                                    terminal_id.clone()
                                )),
                                acp_v1::ToolCallContent::Terminal(acp_v1::Terminal::new("missing")),
                            ]),
                    ),
                    cx,
                )
                .is_err()
        );
        assert_eq!(command.read(cx).source(), "```\noriginal command\n```");
        let (_, call) = thread.tool_call(&id).expect("unchanged tool");
        assert_eq!(call.label.read(cx).source(), "Tool caption");
        assert_eq!(call.terminals().next(), Some(&terminal));
        assert_eq!(call.content().len(), 1);
        thread
            .update_tool_call(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new()
                        .title("changed command")
                        .content(vec![acp_v1::ToolCallContent::Terminal(
                            acp_v1::Terminal::new(terminal_id),
                        )]),
                ),
                cx,
            )
            .expect("valid terminal update");
        assert_eq!(command.read(cx).source(), "```\nchanged command\n```");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.terminals().next(),
            Some(&terminal)
        );
    });
}

#[gpui::test]
async fn test_failed_tool_patch_preserves_presentation_but_applies_status(cx: &mut TestAppContext) {
    init_test(cx);
    for (upsert, status) in [
        (false, acp_v1::ToolCallStatus::InProgress),
        (false, acp_v1::ToolCallStatus::Completed),
        (true, acp_v1::ToolCallStatus::InProgress),
        (true, acp_v1::ToolCallStatus::Completed),
    ] {
        let thread = new_test_thread(cx).await;
        let id = acp_v2::ToolCallId::new("atomic-tool");
        let (request_id, permission) = thread
            .update(cx, |thread, cx| {
                thread.request_tool_call_authorization_with_id(
                    acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Original title")
                        .name("original-tool")
                        .kind(acp_v1::ToolKind::Read)
                        .content(vec!["original output".into()])
                        .raw_input(json!({"original": true}))
                        .raw_output(json!("original raw"))
                        .into(),
                    PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                        "allow",
                        "Allow",
                        acp_v2::PermissionOptionKind::AllowOnce,
                    )]),
                    AuthorizationKind::PermissionGrant,
                    cx,
                )
            })
            .expect("permission request");
        thread.update(cx, |thread, cx| {
            let (_, call) = thread.tool_call(&id).expect("original tool");
            let label = call.label.clone();
            let original_content = match &call.content()[0] {
                ToolCallContent::ContentBlock { block, .. } => {
                    block.markdown().expect("text").clone()
                }
                _ => panic!("text content"),
            };
            let update = acp_v1::ToolCallUpdate::new(
                acp_v1::ToolCallId::new(id.0.clone()),
                acp_v1::ToolCallUpdateFields::new()
                    .title("Changed title")
                    .name("changed-tool")
                    .kind(acp_v1::ToolKind::Execute)
                    .status(status)
                    .content(vec![
                        "changed output".into(),
                        acp_v1::ToolCallContent::Terminal(acp_v1::Terminal::new("missing")),
                    ])
                    .raw_input(json!({"changed": true}))
                    .raw_output(json!("changed raw")),
            )
            .meta(acp_v1::Meta::from_iter([(
                SUBAGENT_SESSION_INFO_META_KEY.into(),
                json!({"session_id": "child", "message_start_index": 0}),
            )]));
            let result = if upsert {
                thread
                    .upsert_tool_call_inner(update, Some(status.into()), cx)
                    .map_err(anyhow::Error::from)
            } else {
                thread.update_tool_call(update, cx)
            };
            assert!(result.is_err(), "unknown terminal must fail conversion");
            let (_, call) = thread.tool_call(&id).expect("tool must remain");
            assert_eq!(call.permission_status(), tool_status_from_v1(status));
            assert_eq!(call.label, label);
            assert_eq!(call.label.read(cx).source(), "Original title");
            assert_eq!(call.kind(), &acp_v2::ToolKind::Read);
            assert_eq!(call.tool_name.as_deref(), Some("original-tool"));
            assert_eq!(call.raw_input, Some(json!({"original": true})));
            assert_eq!(call.raw_output, Some(json!("original raw")));
            assert!(call.subagent_session_info.is_none());
            assert_eq!(original_content.read(cx).source(), "original output");
            let [ToolCallContent::ContentBlock { block, .. }] = call.content() else {
                panic!("original content must remain");
            };
            assert_eq!(block.markdown(), Some(&original_content));
            if status == acp_v1::ToolCallStatus::InProgress {
                assert!(matches!(
                    call.status(),
                    ToolCallStatus::WaitingForConfirmation
                ));
                assert_eq!(call.authorization_id(), Some(request_id));
                assert!(thread.permission_request(request_id).is_some());
                thread.authorize_tool_call(
                    id.clone(),
                    SelectedPermissionOutcome::new(
                        "allow".into(),
                        acp_v2::PermissionOptionKind::AllowOnce,
                    ),
                    cx,
                );
            } else {
                assert!(matches!(call.status(), ToolCallStatus::Completed));
                assert!(call.authorization_id().is_none());
            }
            assert!(thread.permission_request(request_id).is_none());
            assert!(thread.permission_request_for_tool(&id).is_none());
            assert_eq!(thread.pending_permission_requests().count(), 0);
        });
        if status == acp_v1::ToolCallStatus::InProgress {
            assert!(matches!(
                permission.await,
                RequestPermissionOutcome::Selected(outcome) if outcome.option_id == "allow".into()
            ));
        } else {
            assert!(matches!(
                permission.await,
                RequestPermissionOutcome::Cancelled
            ));
        }
        thread.update(cx, |thread, cx| {
            thread
                .update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(id.0.clone()),
                        acp_v1::ToolCallUpdateFields::new()
                            .status(acp_v1::ToolCallStatus::Completed)
                            .content(vec!["corrected output".into()]),
                    ),
                    cx,
                )
                .expect("valid correction after failed patch");
            let (_, call) = thread.tool_call(&id).expect("corrected tool");
            assert!(matches!(call.status(), ToolCallStatus::Completed));
            assert_eq!(call.content()[0].to_markdown(cx), "corrected output");
        });
    }
}
