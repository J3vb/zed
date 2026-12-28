use super::*;

#[gpui::test]
fn test_tool_call_label_fallback(cx: &mut TestAppContext) {
    use markdown::parser::{MarkdownEvent, MarkdownTag};

    init_test(cx);
    let languages =
        cx.update(|cx| Arc::new(LanguageRegistry::test(cx.background_executor().clone())));
    for (call, expected, has_strong_text) in [
        (
            acp_v1::ToolCall::new("tool", "Reading **file**").name("read_file"),
            "Reading **file**",
            true,
        ),
        (acp_v1::ToolCall::new("tool", ""), "Tool call", false),
        (
            acp_v1::ToolCall::new("tool", "\n\t ").name(" \t"),
            "Tool call",
            false,
        ),
        (
            acp_v1::ToolCall::new("tool", "").name("**mcp__tool**"),
            "**mcp__tool**",
            false,
        ),
        (
            acp_v1::ToolCall::new("tool", "\n\t ")
                .name("**mcp__tool**")
                .kind(acp_v1::ToolKind::Edit),
            "**mcp__tool**",
            false,
        ),
        (
            acp_v1::ToolCall::new("tool", "")
                .name("**mcp__tool**")
                .kind(acp_v1::ToolKind::Execute),
            "**mcp__tool**",
            false,
        ),
        (
            acp_v1::ToolCall::new("tool", "").meta(meta_with_tool_name("legacy_tool")),
            "legacy_tool",
            false,
        ),
    ] {
        let call = cx.update(|cx| {
            ToolCall::from_acp(
                call,
                Some(ToolCallStatus::Pending),
                languages.clone(),
                &HashMap::default(),
                cx,
            )
            .expect("tool call should convert")
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let label = call.label.read(cx);
            assert_eq!(label.source().as_ref(), expected);
            assert_eq!(
                label.parsed_markdown().events().iter().any(|(_, event)| {
                    matches!(event, MarkdownEvent::Start(MarkdownTag::Strong))
                }),
                has_strong_text
            );
            if call.title.is_none() {
                assert_eq!(
                    call.to_markdown(cx),
                    format!(
                        "**Tool Call: {}**\nStatus: Pending\n\n",
                        MarkdownEscaped(expected)
                    )
                );
            }
        });
    }
}

#[gpui::test]
async fn v2_tool_titles_remain_plain_text_on_create_and_update(cx: &mut TestAppContext) {
    use markdown::parser::{MarkdownEvent, MarkdownTag};
    init_test(cx);
    let thread = new_test_thread(cx).await;
    for kind in [acp_v2::ToolKind::Read, acp_v2::ToolKind::Edit] {
        thread.update(cx, |thread, cx| {
            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("tool")
                        .kind(kind)
                        .title("**literal**"),
                    cx,
                )
                .expect("tool upsert");
        });
        cx.run_until_parked();
        thread.read_with(cx, |thread, cx| {
            let (_, tool) = thread.tool_call(&"tool".into()).expect("tool");
            let label = tool.label.read(cx);
            assert_eq!(label.source(), "**literal**");
            assert!(
                !label
                    .parsed_markdown()
                    .events()
                    .iter()
                    .any(|(_, event)| matches!(event, MarkdownEvent::Start(MarkdownTag::Strong)))
            );
            assert!(tool.to_markdown(cx).contains(r"\*\*literal\*\*"));
        });
    }
}

#[gpui::test]
fn test_tool_call_label_updates_preserve_titles(cx: &mut TestAppContext) {
    use markdown::parser::{MarkdownEvent, MarkdownTag};

    init_test(cx);
    let languages =
        cx.update(|cx| Arc::new(LanguageRegistry::test(cx.background_executor().clone())));
    let mut call = cx.update(|cx| {
        ToolCall::from_acp(
            acp_v1::ToolCall::new("tool", ""),
            Some(ToolCallStatus::Pending),
            languages.clone(),
            &HashMap::default(),
            cx,
        )
        .expect("tool call should convert")
    });
    for (update, expected, has_strong_text) in [
        (
            acp_v1::ToolCallUpdateFields::new().name("**tool_name**"),
            "**tool_name**",
            false,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().title("**Readable title**"),
            "**Readable title**",
            true,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().name("renamed_tool"),
            "**Readable title**",
            true,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().kind(acp_v1::ToolKind::Execute),
            "**Readable title**",
            false,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().kind(acp_v1::ToolKind::Read),
            "**Readable title**",
            true,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().title("\n\t "),
            "renamed_tool",
            false,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().name(" \t"),
            "Tool call",
            false,
        ),
        (
            acp_v1::ToolCallUpdateFields::new()
                .title("**same_name**")
                .name("**same_name**"),
            "**same_name**",
            true,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().name("different_name"),
            "**same_name**",
            true,
        ),
    ] {
        cx.update(|cx| {
            call.apply_patch(
                ToolCallPatch::legacy(update, None),
                languages.clone(),
                ToolTerminalResolver::registered(&HashMap::default()),
                cx,
            )
            .expect("tool label update should apply");
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let label = call.label.read(cx);
            assert_eq!(label.source().as_ref(), expected);
            assert_eq!(
                label.parsed_markdown().events().iter().any(|(_, event)| {
                    matches!(event, MarkdownEvent::Start(MarkdownTag::Strong))
                }),
                has_strong_text
            );
        });
    }
}

#[gpui::test]
async fn test_tool_call_name_precedence_and_updates(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("failed to create ACP thread");

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new("tool-call", "Tool call")
                        .name("first_class")
                        .meta(meta_with_tool_name("legacy")),
                ),
                cx,
            )
        })
        .expect("failed to create first-class named tool call");

    thread.read_with(cx, |thread, _| {
        let Some(AgentThreadEntry::ToolCall(tool_call)) = thread.entries.last() else {
            unreachable!("tool call update must create a tool call entry");
        };
        assert_eq!(tool_call.tool_name.as_deref(), Some("first_class"));
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new("legacy-tool-call", "Legacy tool call")
                        .meta(meta_with_tool_name("legacy")),
                ),
                cx,
            )
        })
        .expect("failed to create legacy named tool call");

    thread.read_with(cx, |thread, _| {
        let Some(AgentThreadEntry::ToolCall(tool_call)) = thread.entries.last() else {
            unreachable!("tool call update must create a tool call entry");
        };
        assert_eq!(tool_call.tool_name.as_deref(), Some("legacy"));
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(
                    acp_v1::ToolCallUpdate::new("tool-call", acp_v1::ToolCallUpdateFields::new())
                        .meta(meta_with_tool_name("legacy_update")),
                ),
                cx,
            )
        })
        .expect("failed to apply stale legacy tool-call name update");

    thread.read_with(cx, |thread, _| {
        let Some(tool_call) = thread.entries.iter().find_map(|entry| match entry {
            AgentThreadEntry::ToolCall(tool_call)
                if tool_call.id == acp_v2::ToolCallId::new("tool-call") =>
            {
                Some(tool_call)
            }
            _ => None,
        }) else {
            unreachable!("tool call update must create a tool call entry");
        };
        assert_eq!(tool_call.tool_name.as_deref(), Some("first_class"));
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(
                    acp_v1::ToolCallUpdate::new(
                        "legacy-tool-call",
                        acp_v1::ToolCallUpdateFields::new().name("first_class_update"),
                    )
                    .meta(meta_with_tool_name("ignored_legacy_update")),
                ),
                cx,
            )
        })
        .expect("failed to apply first-class tool-call name update");

    thread.read_with(cx, |thread, _| {
        let Some(tool_call) = thread.entries.iter().find_map(|entry| match entry {
            AgentThreadEntry::ToolCall(tool_call)
                if tool_call.id == acp_v2::ToolCallId::new("legacy-tool-call") =>
            {
                Some(tool_call)
            }
            _ => None,
        }) else {
            unreachable!("tool call update must create a tool call entry");
        };
        assert_eq!(tool_call.tool_name.as_deref(), Some("first_class_update"));
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(acp_v1::ToolCall::new(
                    "late-legacy-tool-call",
                    "Late legacy tool call",
                )),
                cx,
            )
        })
        .expect("failed to create unnamed tool call");
    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(
                    acp_v1::ToolCallUpdate::new(
                        "late-legacy-tool-call",
                        acp_v1::ToolCallUpdateFields::new(),
                    )
                    .meta(meta_with_tool_name("late_legacy")),
                ),
                cx,
            )
        })
        .expect("failed to apply late legacy tool-call name");

    thread.read_with(cx, |thread, _| {
        let Some(AgentThreadEntry::ToolCall(tool_call)) = thread.entries.last() else {
            unreachable!("tool call update must preserve the tool call entry");
        };
        assert_eq!(tool_call.tool_name.as_deref(), Some("late_legacy"));
    });
}
