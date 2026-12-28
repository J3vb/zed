use super::*;

#[gpui::test]
async fn test_thread_search_highlights_expanded_compaction_details(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search bar should be open");
    let source_json = json!([
        {
            "type": "text",
            "text": "Retained summary",
            "_meta": {"origin": {"parts": ["context", {"revision": 1}]}}
        },
        {
            "type": "resource",
            "resource": {
                "text": "retained resource details",
                "uri": "summary://context",
                "mimeType": "text/markdown",
                "_meta": {"snapshot": {"revision": 2}}
            },
            "_meta": {"origin": {"kind": "summary"}}
        },
        {
            "type": "_future_summary",
            "payload": {"nested": [1, {"value": "original"}]},
            "_meta": {"origin": {"kind": "future"}}
        }
    ]);
    let source: Vec<acp_v2::ContentBlock> =
        serde_json::from_value(source_json.clone()).expect("valid shared summary content");

    for (update, query, expected_source) in [
        (
            acp_v2::CompactionUpdate::new("failed")
                .status(acp_v2::CompactionStatus::Failed)
                .error("model *still* unavailable <details>"),
            "model *still* unavailable <details>",
            Vec::new(),
        ),
        (
            acp_v2::CompactionUpdate::new("completed")
                .status(acp_v2::CompactionStatus::Completed)
                .summary(source.clone()),
            "retained resource details",
            source,
        ),
    ] {
        let compaction_id = update.compaction_id.clone();
        let status = update.status.clone();
        let is_error = expected_source.is_empty();
        thread.update(cx, |thread, cx| {
            thread.upsert_context_compaction_update(update, cx);
        });
        cx.run_until_parked();

        let (entry_index, markdown) = thread.read_with(cx, |thread, cx| {
            let (entry_index, entry) = thread
                .entries()
                .iter()
                .enumerate()
                .next_back()
                .expect("compaction entry should exist");
            let AgentThreadEntry::ContextCompaction(compaction) = entry else {
                panic!("expected a compaction entry");
            };
            assert_eq!(compaction.summary.source_blocks(), expected_source);
            if !is_error {
                assert_eq!(
                    serde_json::to_value(compaction.summary.source_blocks())
                        .expect("serializable shared summary"),
                    source_json
                );
            }
            let markdown = compaction
                .summary
                .markdowns()
                .chain(compaction.error.iter())
                .find(|markdown| markdown.read(cx).source().contains(query))
                .expect("compaction should retain searchable details")
                .clone();
            (entry_index, markdown)
        });
        thread_view.update_in(cx, |view, window, cx| {
            view.toggle_compaction_expansion(entry_index, window, cx);
        });
        search_bar.update_in(cx, |search_bar, window, cx| {
            search_bar.query_editor.update(cx, |editor, cx| {
                editor.set_text(query, window, cx);
            });
            search_bar.update_matches(window, cx);
        });
        cx.run_until_parked();

        search_bar.read_with(cx, |search_bar, _| {
            assert_eq!(search_bar.match_count(), 1);
            assert_eq!(search_bar.active_match_index(), Some(0));
        });
        assert!(
            markdown.read_with(cx, |markdown, _| !markdown.search_highlights().is_empty()),
            "the visible compaction details should be highlighted",
        );

        let replacement_query = "updated searchable details";
        let replacement_source = if is_error {
            Vec::new()
        } else {
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                replacement_query,
            ))]
        };
        let replacement =
            acp_v2::CompactionUpdate::new(compaction_id.clone()).status(status.clone());
        let replacement = if is_error {
            replacement.error(replacement_query)
        } else {
            replacement.summary(replacement_source.clone())
        };
        thread.update(cx, |thread, cx| {
            thread.upsert_context_compaction_update(replacement, cx);
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            0,
            "replacement should refresh search without changing the query"
        );
        assert!(markdown.read_with(cx, |markdown, _| markdown.search_highlights().is_empty()));
        let replacement_markdown = thread.read_with(cx, |thread, cx| {
            let AgentThreadEntry::ContextCompaction(compaction) = thread
                .entries()
                .get(entry_index)
                .expect("compaction entry should remain")
            else {
                panic!("replacement should retain the compaction entry");
            };
            assert_eq!(compaction.summary.source_blocks(), replacement_source);
            compaction
                .summary
                .markdowns()
                .chain(compaction.error.iter())
                .find(|markdown| markdown.read(cx).source().as_ref() == replacement_query)
                .expect("replacement should have searchable details")
                .clone()
        });
        search_bar.update_in(cx, |search_bar, window, cx| {
            search_bar.query_editor.update(cx, |editor, cx| {
                editor.set_text(replacement_query, window, cx);
            });
            search_bar.update_matches(window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            1
        );
        assert!(replacement_markdown.read_with(cx, |markdown, _| {
            !markdown.search_highlights().is_empty()
        }));

        thread_view.update_in(cx, |view, window, cx| {
            view.toggle_compaction_expansion(entry_index, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            0
        );
        assert!(replacement_markdown.read_with(cx, |markdown, _| {
            markdown.search_highlights().is_empty()
        }));

        thread_view.update_in(cx, |view, window, cx| {
            view.toggle_compaction_expansion(entry_index, window, cx);
        });
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            1
        );
        thread.update(cx, |thread, cx| {
            thread.upsert_context_compaction_update(
                acp_v2::CompactionUpdate::new(compaction_id)
                    .status(status)
                    .summary(None::<Vec<acp_v2::ContentBlock>>)
                    .error(None::<String>),
                cx,
            );
        });
        cx.run_until_parked();
        cx.executor()
            .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
        cx.run_until_parked();
        thread.read_with(cx, |thread, _| {
            let AgentThreadEntry::ContextCompaction(compaction) = thread
                .entries()
                .get(entry_index)
                .expect("compaction entry should remain")
            else {
                panic!("clearing details should retain the compaction entry");
            };
            assert!(compaction.summary.source_blocks().is_empty());
            assert_eq!(compaction.summary.blocks().len(), 0);
            assert!(compaction.error.is_none());
        });
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            0,
            "clearing visible details should refresh search"
        );
        assert!(replacement_markdown.read_with(cx, |markdown, _| {
            markdown.search_highlights().is_empty()
        }));
    }
}

#[gpui::test]
async fn test_thread_search_tracks_tool_name_fallback(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search should be open");
    search_bar.update_in(cx, |search_bar, window, cx| {
        search_bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mcp__search_tool", window, cx);
        });
        search_bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    for (update, expected_count) in [
        (
            acp_v1::SessionUpdate::ToolCall(
                acp_v1::ToolCall::new("tool", "")
                    .name("mcp__search_tool")
                    .status(acp_v1::ToolCallStatus::Completed),
            ),
            1,
        ),
        (
            acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                "tool",
                acp_v1::ToolCallUpdateFields::new().title("Reading **file**"),
            )),
            0,
        ),
        (
            acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                "tool",
                acp_v1::ToolCallUpdateFields::new().title("\n\t "),
            )),
            1,
        ),
    ] {
        thread
            .update(cx, |thread, cx| thread.handle_session_update(update, cx))
            .expect("tool update should apply");
        cx.run_until_parked();
        cx.executor()
            .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
        cx.run_until_parked();
        assert_eq!(
            search_bar.read_with(cx, |search_bar, _| search_bar.match_count()),
            expected_count
        );
        thread.read_with(cx, |thread, cx| {
            let (_, call) = thread
                .tool_call(&acp_v2::ToolCallId::new("tool"))
                .expect("tool call should exist");
            assert_eq!(
                !call.label.read(cx).search_highlights().is_empty(),
                expected_count > 0
            );
        });
    }
}

#[gpui::test]
async fn test_thread_search_refreshes_on_new_thread_entry(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("First reply mentions banana once.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Tell me about banana", cx))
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
            editor.set_text("banana", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    let count_before = bar.read_with(cx, |bar, _| bar.match_count());
    assert!(
        count_before >= 2,
        "expected at least two initial matches, got {count_before}",
    );

    bar.update_in(cx, |bar, window, cx| {
        bar.select_next_match(
            &super::super::thread_search_bar::SelectNextThreadMatch,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.active_match_index()),
        Some(1),
        "setup precondition: second match should be active before the refresh",
    );

    // Advance past the debounced thread-update rescan.
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Banana banana: two more banana hits here.".into()),
    )]);
    thread
        .update(cx, |thread, cx| thread.send_raw("More banana please", cx))
        .await
        .unwrap();
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();

    let (count_after, active_after) =
        bar.read_with(cx, |bar, _| (bar.match_count(), bar.active_match_index()));
    assert!(
        count_after > count_before,
        "thread subscription should refresh matches after new content \
             streamed in: before={count_before}, after={count_after}",
    );
    assert_eq!(
        active_after,
        Some(1),
        "refreshing matches should preserve the active result when it still exists",
    );
}
