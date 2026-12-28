use super::*;

#[gpui::test]
async fn test_thread_search_refreshes_appended_historical_tool_content(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let tool_call_id = acp_v2::ToolCallId::new("historical-chunks");
    let later_tool_call_id = acp_v2::ToolCallId::new("later-tool");
    for (id, text) in [
        ("historical-chunks", "Original mango output"),
        ("later-tool", "Unchanged later output"),
    ] {
        thread
            .update(cx, |thread, cx| {
                thread.upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new(id)
                        .title("Inspect output")
                        .status(acp_v2::ToolCallStatus::Completed)
                        .content(vec![text.into()]),
                    cx,
                )
            })
            .expect("tool patch should apply");
    }
    cx.run_until_parked();
    let (original_index, original_markdown, later_index, entry_count) =
        thread.read_with(cx, |thread, _| {
            let (index, call) = thread.tool_call(&tool_call_id).expect("historical tool");
            let (later_index, _) = thread
                .tool_call(&later_tool_call_id)
                .expect("interleaved later tool");
            assert!(index < later_index);
            (
                index,
                call.content()
                    .first()
                    .expect("original output")
                    .markdown()
                    .expect("original Markdown")
                    .clone(),
                later_index,
                thread.entries().len(),
            )
        });
    thread_view.update_in(cx, |view, window, cx| {
        view.entry_view_state.update(cx, |state, _| {
            state.expand_tool_call(tool_call_id.clone());
            state.expand_tool_call(later_tool_call_id.clone());
        });
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search should be open");
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_source_ranges()),
        vec![9..14],
    );
    thread
        .update(cx, |thread, cx| {
            thread.append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("historical-chunks", " New mango chunk"),
                cx,
            )
        })
        .expect("chunk should append to the historical tool");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_source_ranges()),
        vec![9..14, 26..31],
        "the active query must refresh without an explicit update_matches",
    );
    thread.read_with(cx, |thread, cx| {
        assert_eq!(thread.entries().len(), entry_count);
        let (index, call) = thread.tool_call(&tool_call_id).expect("historical tool");
        assert_eq!(index, original_index);
        let [original] = call.content() else {
            panic!("expected the chunk to continue the original output");
        };
        assert_eq!(original.markdown(), Some(&original_markdown));
        let original_markdown = original_markdown.read(cx);
        assert_eq!(
            original_markdown.source(),
            "Original mango output New mango chunk"
        );
        assert_eq!(original_markdown.search_highlights(), &[9..14, 26..31]);
        let (index, later_call) = thread.tool_call(&later_tool_call_id).expect("later tool");
        assert_eq!(index, later_index);
        let [later_content] = later_call.content() else {
            panic!("appending to the older tool must leave the later tool unchanged");
        };
        let later_markdown = later_content.markdown().expect("later Markdown").read(cx);
        assert_eq!(later_markdown.source(), "Unchanged later output");
        assert!(later_markdown.search_highlights().is_empty());
    });
}

#[gpui::test]
async fn test_thread_search_scrolls_to_later_user_message_match(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("First reply, no fruit here.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("First question", cx))
        .await
        .unwrap();
    cx.run_until_parked();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Second reply, still no fruit.".into()),
    )]);
    thread
        .update(cx, |thread, cx| thread.send_raw("Where is the papaya?", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    let papaya_entry_ix = thread.read_with(cx, |thread, _| {
        thread
            .entries()
            .iter()
            .rposition(|entry| matches!(entry, AgentThreadEntry::UserMessage(_)))
            .expect("a user message entry should exist")
    });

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

    bar.read_with(cx, |bar, _| {
        assert_eq!(
            bar.match_count(),
            1,
            "only the second user message matches 'papaya'"
        );
    });

    thread_view.read_with(cx, |view, _| {
        assert_eq!(
            view.list_state.logical_scroll_top().item_ix,
            papaya_entry_ix,
            "list should scroll to the user-message entry that owns the match",
        );
    });
}

/// Passive rescans (streaming updates, unrelated expansion toggles, query
/// refinement) must not yank the list back to the active match.
#[gpui::test]
async fn test_thread_search_passive_rescan_preserves_scroll(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("First reply, no fruit here.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("First question", cx))
        .await
        .unwrap();
    cx.run_until_parked();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Second reply, still no fruit.".into()),
    )]);
    thread
        .update(cx, |thread, cx| thread.send_raw("Where is the papaya?", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    let papaya_entry_ix = thread.read_with(cx, |thread, _| {
        thread
            .entries()
            .iter()
            .rposition(|entry| matches!(entry, AgentThreadEntry::UserMessage(_)))
            .expect("a user message entry should exist")
    });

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

    // The initial query activates (and scrolls to) the only match.
    thread_view.read_with(cx, |view, _| {
        assert_eq!(
            view.list_state.logical_scroll_top().item_ix,
            papaya_entry_ix,
        );
    });

    // Simulate the user scrolling elsewhere, then a passive rescan re-running
    // the matcher while the same hit stays active.
    thread_view.update(cx, |view, _| {
        view.list_state.scroll_to(gpui::ListOffset {
            item_ix: 0,
            offset_in_item: gpui::px(0.),
        });
    });
    bar.update_in(cx, |bar, window, cx| {
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    thread_view.read_with(cx, |view, _| {
        assert_eq!(
            view.list_state.logical_scroll_top().item_ix,
            0,
            "a passive rescan must not scroll back to the active match",
        );
    });
}

#[gpui::test]
async fn test_thread_search_dismiss_clears_highlights(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Mango is a tropical fruit.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());

    thread
        .update(cx, |thread, cx| thread.send_raw("Tell me about mango", cx))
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
        .unwrap();
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    let entries = thread.read_with(cx, |thread, _| thread.entries().len());
    assert!(entries > 0);

    bar.update(cx, |bar, cx| bar.clear_highlights(cx));
    cx.run_until_parked();

    bar.read_with(cx, |bar, _| {
        assert_eq!(bar.match_count(), 0);
        assert!(bar.active_match_index().is_none());
    });
}

#[gpui::test]
async fn test_thread_search_release_clears_markdown_highlights(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Mango is a tropical fruit.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Tell me about mango", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let assistant_markdown = thread.read_with(cx, |thread, _| {
        thread
            .entries()
            .iter()
            .find_map(|entry| match entry {
                AgentThreadEntry::AssistantMessage(message) => {
                    message.chunks.iter().find_map(|chunk| match chunk {
                        AssistantMessageChunk::Message { block, .. } => {
                            block.markdowns().next().cloned()
                        }
                        AssistantMessageChunk::Thought { .. } => None,
                    })
                }
                _ => None,
            })
            .expect("assistant message should have markdown")
    });

    let entry_view_state = active_thread(&conversation_view, cx)
        .read_with(cx, |view, _| view.entry_view_state.clone());
    let on_activate_match: Arc<dyn Fn(usize, &mut Window, &mut App)> = Arc::new(|_, _, _| {});
    let bar = cx.update(|window, cx| {
        cx.new(|cx| {
            super::super::thread_search_bar::ThreadSearchBar::new(
                thread.clone(),
                entry_view_state,
                on_activate_match,
                window,
                cx,
            )
        })
    });

    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    assert!(
        assistant_markdown.read_with(cx, |markdown, _| !markdown.search_highlights().is_empty()),
        "search should have highlighted the assistant markdown before release",
    );

    drop(bar);
    cx.update(|_, _| {});
    cx.run_until_parked();

    assert!(
        assistant_markdown.read_with(cx, |markdown, _| markdown.search_highlights().is_empty()),
        "releasing the search bar should clear retained markdown highlights",
    );
}
