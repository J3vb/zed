use super::*;

#[gpui::test]
async fn test_thread_search_includes_expanded_tool_call_content(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("search-tool-content");
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(
        acp_v1::ToolCall::new(
            acp_v1::ToolCallId::new(tool_call_id.0.clone()),
            "Inspect output",
        )
        .kind(acp_v1::ToolKind::Other)
        .status(acp_v1::ToolCallStatus::Completed)
        .content(vec!["Tool output mentions papaya once.".into()]),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Run the tool", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();

    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread_search_bar should be set after toggle_search");
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("papaya", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "collapsed tool-call content should not be searched",
    );

    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, _cx| {
            state.expand_tool_call(tool_call_id);
        });
    });
    bar.update_in(cx, |bar, window, cx| {
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        1,
        "expanded tool-call content should be searchable",
    );

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    "search-tool-content",
                    acp_v1::ToolCallUpdateFields::new().content(vec![
                        acp_v1::ToolCallContent::Content(acp_v1::Content::new(
                            acp_v1::ContentBlock::Text(acp_v1::TextContent::new(
                                "Replacement contains mango.",
                            )),
                        )),
                        acp_v1::ToolCallContent::Content(acp_v1::Content::new(
                            acp_v1::ContentBlock::Resource(acp_v1::EmbeddedResource::new(
                                acp_v1::EmbeddedResourceResource::TextResourceContents(
                                    acp_v1::TextResourceContents::new(
                                        "Resource mango output.",
                                        "tool://replacement",
                                    )
                                    .mime_type("text/markdown".to_string()),
                                ),
                            )),
                        )),
                    ]),
                )),
                cx,
            )
        })
        .expect("tool output replacement should apply");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "replaced tool output should no longer match the old query",
    );

    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        2,
        "all Markdown leaves in replacement tool output should be searchable",
    );

    for (fields, expected_matches) in [
        (
            acp_v1::ToolCallUpdateFields::new()
                .content(vec![])
                .raw_output(serde_json::json!("Raw mango")),
            1,
        ),
        (
            acp_v1::ToolCallUpdateFields::new().raw_output(serde_json::json!("Raw mango mango")),
            2,
        ),
    ] {
        thread
            .update(cx, |thread, cx| {
                thread.handle_session_update(
                    acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                        "search-tool-content",
                        fields,
                    )),
                    cx,
                )
            })
            .expect("raw output update should apply");
        cx.run_until_parked();
        cx.executor()
            .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(
            bar.read_with(cx, |bar, _| bar.match_count()),
            expected_matches,
            "expanded tool search should track the latest raw fallback",
        );
    }
}

#[gpui::test]
async fn test_new_patch_hunk_auto_expands_only_on_creation(cx: &mut TestAppContext) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    cx.update(|cx| {
        AgentSettings::override_global(
            AgentSettings {
                expand_edit_card: true,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let tool_call_id = acp_v2::ToolCallId::new("new-patch");

    let patch: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
            "toolCallId": "new-patch",
            "title": "Edit file",
            "kind": "edit",
            "content": [{
                "type": "diff",
                "changes": [{"operation": "modify", "path": "/tmp/new-patch"}],
                "patch": {
                    "format": "git_patch",
                    "text": "diff --git a//tmp/new-patch b//tmp/new-patch\n--- a//tmp/new-patch\n+++ b//tmp/new-patch\n@@ -1 +1 @@\n-old patch\n+new patch\n"
                }
            }]
        }))
        .expect("new patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(patch, cx))
        .expect("new patch should apply");
    cx.run_until_parked();

    let (entry_index, hunk_buffer) = thread.read_with(cx, |thread, _| {
        let (entry_index, call) = thread.tool_call(&tool_call_id).expect("new tool exists");
        let [acp_thread::ToolCallContent::DiffPatch { render, .. }] = call.content() else {
            panic!("expected patch content");
        };
        (entry_index, render.files[0].hunks[0].buffer.clone())
    });
    let original_editor = thread_view.read_with(cx, |view, cx| {
        let state = view.entry_view_state.read(cx);
        assert!(state.is_tool_call_expanded(&tool_call_id));
        assert!(
            state.is_tool_call_content_visible(
                thread
                    .read(cx)
                    .tool_call(&tool_call_id)
                    .expect("tool exists")
                    .1
            )
        );
        state
            .entry(entry_index)
            .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
            .expect("hunk editor should be renderable")
    });

    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, _| {
            state.collapse_tool_call(&tool_call_id);
        });
    });
    let metadata: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
        "toolCallId": "new-patch",
        "title": "Renamed edit"
    }))
    .expect("metadata patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(metadata, cx))
        .expect("metadata patch should apply");
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        let state = view.entry_view_state.read(cx);
        assert!(!state.is_tool_call_expanded(&tool_call_id));
        assert_eq!(
            state
                .entry(entry_index)
                .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer)),
            Some(original_editor),
        );
    });
}

#[gpui::test]
async fn test_awaiting_authorization_searches_visible_patch_content(cx: &mut TestAppContext) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    cx.update(|cx| {
        AgentSettings::override_global(
            AgentSettings {
                expand_edit_card: false,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let tool_call_id = acp_v2::ToolCallId::new("authorization-patch");
    let patch: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
            "toolCallId": "authorization-patch",
            "title": "Review patch",
            "content": [
                {
                    "type": "diff",
                    "changes": [{"operation": "modify", "path": "/tmp/review"}],
                    "patch": {
                        "format": "git_patch",
                        "text": "diff --git a//tmp/review b//tmp/review\n--- a//tmp/review\n+++ b//tmp/review\n@@ -1 +1 @@\n-review deleted\n+review added\n"
                    }
                },
                {"type": "content", "content": {"type": "text", "text": "Review markdown"}}
            ]
        }))
        .expect("patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(patch, cx))
        .expect("patch should apply");
    cx.run_until_parked();
    let _authorization = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new(),
                ),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "allow-review",
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                acp_thread::AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("authorization should preserve the existing patch");
    cx.run_until_parked();

    let (entry_index, hunk_buffer) = thread.read_with(cx, |thread, _| {
        let (entry_index, call) = thread.tool_call(&tool_call_id).expect("tool exists");
        let request_id = call.authorization_id().expect("authorization exists");
        assert!(thread.permission_request(request_id).is_some());
        let [acp_thread::ToolCallContent::DiffPatch { render, .. }, ..] = call.content() else {
            panic!("expected patch content");
        };
        (entry_index, render.files[0].hunks[0].buffer.clone())
    });
    thread_view.read_with(cx, |view, cx| {
        let state = view.entry_view_state.read(cx);
        assert!(!state.is_tool_call_expanded(&tool_call_id));
        assert!(
            state.is_tool_call_content_visible(
                thread
                    .read(cx)
                    .tool_call(&tool_call_id)
                    .expect("tool exists")
                    .1
            )
        );
        assert!(
            state
                .entry(entry_index)
                .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
                .is_some()
        );
    });

    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("search should be open");
    for query in ["review deleted", "review added", "Review markdown"] {
        search_bar.update_in(cx, |bar, window, cx| {
            bar.query_editor.update(cx, |editor, cx| {
                editor.set_text(query, window, cx);
            });
            bar.update_matches(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |bar, _| bar.match_count()),
            1,
            "{query}"
        );
    }
    assert!(
        search_bar.read_with(cx, |bar, _| bar
            .is_patch_buffer_subscribed(hunk_buffer.entity_id())),
        "visible patch buffer should remain subscribed while awaiting authorization"
    );
}
