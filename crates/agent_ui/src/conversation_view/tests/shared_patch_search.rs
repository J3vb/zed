use super::*;

#[gpui::test]
async fn test_thread_search_tracks_shared_tool_patch_content_and_raw_fallback(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let tool_call_id = acp_v2::ToolCallId::new("shared-search-tool");

    let patch: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
        "toolCallId": "shared-search-tool",
        "title": "Inspect output",
        "status": "completed",
        "content": [{
            "type": "content",
            "content": {"type": "text", "text": "Structured papaya output"}
        }],
        "rawOutput": "Raw mango output"
    }))
    .expect("initial tool patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(patch, cx))
        .expect("initial tool patch should apply");
    cx.run_until_parked();

    let original_index = thread.read_with(cx, |thread, _| {
        let (index, call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(call.content().len(), 1);
        index
    });

    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search should be open");
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("papaya", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 0);

    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, _| {
            state.expand_tool_call(tool_call_id.clone());
        });
    });
    search_bar.update_in(cx, |bar, window, cx| bar.update_matches(window, cx));
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 1);

    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "structured content should hide the raw fallback",
    );

    let patch: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
            "toolCallId": "shared-search-tool",
            "content": [{
                "type": "diff",
                "changes": [{"operation": "modify", "path": "/tmp/output"}],
                "patch": {
                    "format": "git_patch",
                    "text": "diff --git a//tmp/output b//tmp/output\n--- a//tmp/output\n+++ b//tmp/output\n@@ -1 +1 @@\n-old output\n+durian patch\n"
                }
            }]
        }))
        .expect("diff patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(patch, cx))
        .expect("diff patch should apply");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 0);

    thread.read_with(cx, |thread, _| {
        let (index, call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(
            index, original_index,
            "patches must reuse the existing tool row"
        );
        assert!(matches!(
            call.content(),
            [acp_thread::ToolCallContent::DiffPatch { source, .. }]
                if source
                    .patch
                    .as_ref()
                    .is_some_and(|patch| patch.text.contains("durian patch"))
        ));
    });
    let hunk_buffer = thread_view.read_with(cx, |view, cx| {
        let (_, call) = thread
            .read(cx)
            .tool_call(&tool_call_id)
            .expect("tool exists");
        let [acp_thread::ToolCallContent::DiffPatch { render, .. }] = call.content() else {
            panic!("expected a structured patch");
        };
        assert_eq!(render.files.len(), 1);
        assert_eq!(render.files[0].hunks.len(), 1);
        let hunk = &render.files[0].hunks[0];
        assert_eq!(hunk.header.to_string(), "@@ -1 +1 @@");
        let editor = view
            .entry_view_state
            .read(cx)
            .entry(original_index)
            .and_then(|entry| entry.editor_for_patch_hunk(&hunk.buffer))
            .expect("patch hunk editor");
        assert!(editor.read(cx).read_only(cx));
        assert!(
            editor
                .read(cx)
                .buffer()
                .read(cx)
                .snapshot(cx)
                .text()
                .contains("durian patch")
        );
        assert!(
            editor
                .read(cx)
                .buffer()
                .read(cx)
                .snapshot(cx)
                .text()
                .contains("old output"),
            "expanded patch text must include deleted lines",
        );
        assert!(
            editor
                .read(cx)
                .buffer()
                .read(cx)
                .snapshot(cx)
                .diff_hunks()
                .next()
                .is_some(),
            "patch hunk should render as an inline diff",
        );
        hunk.buffer.clone()
    });
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("durian patch", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 1);

    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("old output", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 1);
    search_bar.update_in(cx, |bar, window, cx| {
        bar.select_next_match(
            &super::super::thread_search_bar::SelectNextThreadMatch,
            window,
            cx,
        );
    });
    let selected_text = thread_view.update(cx, |view, cx| {
        let editor = view
            .entry_view_state
            .read(cx)
            .entry(original_index)
            .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
            .expect("patch hunk editor");
        editor.update(cx, |editor, cx| {
            let selection = editor.selections.newest_anchor().range();
            editor
                .buffer()
                .read(cx)
                .snapshot(cx)
                .text_for_range(selection)
                .collect::<String>()
        })
    });
    assert_eq!(selected_text, "old output");

    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("durian patch", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    search_bar.update_in(cx, |bar, window, cx| {
        bar.select_next_match(
            &super::super::thread_search_bar::SelectNextThreadMatch,
            window,
            cx,
        );
    });
    let selected_text = thread_view.update(cx, |view, cx| {
        let editor = view
            .entry_view_state
            .read(cx)
            .entry(original_index)
            .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
            .expect("patch hunk editor");
        editor.update(cx, |editor, cx| {
            let selection = editor.selections.newest_anchor().range();
            editor
                .buffer()
                .read(cx)
                .snapshot(cx)
                .text_for_range(selection)
                .collect::<String>()
        })
    });
    assert_eq!(selected_text, "durian patch");

    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("late deleted", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 0);

    let (delayed_diff, finish_diff) = cx.update(|_, cx| {
        let mut source_buffer = None;
        hunk_buffer
            .read(cx)
            .for_each_buffer(&mut |buffer| source_buffer = Some(buffer.clone()));
        let source_buffer = source_buffer.expect("patch hunk source buffer");
        let snapshot = source_buffer.read(cx).snapshot();
        let delayed_diff = cx.new(|cx| BufferDiff::new(&snapshot, None, None, cx));
        let finish_diff = delayed_diff.update(cx, |diff, cx| {
            diff.set_base_text(Some(Arc::from("late deleted\n")), snapshot.text, cx)
        });
        (delayed_diff, finish_diff)
    });
    finish_diff.await;
    cx.update(|_, cx| {
        hunk_buffer.update(cx, |buffer, cx| {
            buffer.add_diff(delayed_diff, cx);
            buffer.set_all_diff_hunks_expanded(cx);
        });
    });
    cx.run_until_parked();
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "the active query should await the patch buffer's debounced refresh",
    );
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    let expected_start = cx.read(|cx| {
        hunk_buffer
            .read(cx)
            .snapshot(cx)
            .text()
            .find("late deleted")
            .expect("deleted text should appear in the expanded diff")
    });
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_source_ranges()),
        vec![expected_start..expected_start + "late deleted".len()],
    );
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("durian patch", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    let expected_start = cx.read(|cx| {
        hunk_buffer
            .read(cx)
            .snapshot(cx)
            .text()
            .find("durian patch")
            .expect("new text should follow the deleted diff rows")
    });
    assert_eq!(
        search_bar.read_with(cx, |bar, _| bar.match_source_ranges()),
        vec![expected_start..expected_start + "durian patch".len()],
    );
    thread_view.read_with(cx, |view, cx| {
        let editor = view
            .entry_view_state
            .read(cx)
            .entry(original_index)
            .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
            .expect("patch hunk editor should still be displayed");
        assert!(editor.read(cx).read_only(cx));
    });

    let patch: acp_v2::ToolCallUpdate = serde_json::from_value(json!({
        "toolCallId": "shared-search-tool",
        "content": null
    }))
    .expect("clear patch should deserialize");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(patch, cx))
        .expect("clear patch should apply");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 0);
    thread_view.read_with(cx, |view, cx| {
        assert!(
            view.entry_view_state
                .read(cx)
                .entry(original_index)
                .and_then(|entry| entry.editor_for_patch_hunk(&hunk_buffer))
                .is_none(),
            "clearing a patch must discard its hunk editor",
        );
    });
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("durian patch", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 0);

    thread.read_with(cx, |thread, _| {
        let (index, call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(index, original_index);
        assert_eq!(
            call.content().len(),
            1,
            "clearing content restores raw output"
        );
    });
    search_bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 1);
}
