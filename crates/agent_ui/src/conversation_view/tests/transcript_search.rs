use super::*;

#[gpui::test]
async fn test_thread_search_finds_matches_across_entries(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new(
            "Yes, you can substitute banana for plantain in this recipe.".into(),
        ),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());

    thread
        .update(cx, |thread, cx| {
            thread.send_raw("Can I use banana here?", cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new(
            "Banana yogurt also works as a topping; whisk the banana smooth first.".into(),
        ),
    )]);

    thread
        .update(cx, |thread, cx| {
            thread.send_raw("What about as a topping?", cx)
        })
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

    let (match_count, active_text) =
        bar.read_with(cx, |bar, cx| (bar.match_count(), bar.active_match_text(cx)));
    assert_eq!(
        match_count, 4,
        "expected 4 matches for case-insensitive 'banana'"
    );
    assert_eq!(active_text.as_deref(), Some("1/4"));

    thread_view.read_with(cx, |view, _| {
        assert_eq!(view.list_state.logical_scroll_top().item_ix, 0);
    });

    bar.update_in(cx, |bar, window, cx| {
        bar.select_next_match(
            &super::super::thread_search_bar::SelectNextThreadMatch,
            window,
            cx,
        );
    });
    cx.run_until_parked();
    let active_text_2 = bar.read_with(cx, |bar, cx| bar.active_match_text(cx));
    assert_eq!(active_text_2.as_deref(), Some("2/4"));

    bar.update_in(cx, |bar, window, cx| {
        bar.select_prev_match(
            &super::super::thread_search_bar::SelectPreviousThreadMatch,
            window,
            cx,
        );
    });
    let active_text_3 = bar.read_with(cx, |bar, cx| bar.active_match_text(cx));
    assert_eq!(active_text_3.as_deref(), Some("1/4"));

    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("apple", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    let (match_count_apple, active_text_apple) =
        bar.read_with(cx, |bar, cx| (bar.match_count(), bar.active_match_text(cx)));
    assert_eq!(match_count_apple, 0);
    assert_eq!(active_text_apple.as_deref(), Some("0/0"));
}

#[gpui::test]
async fn test_thread_search_skips_link_destinations(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new(
            "Updated [docs/guava.md](file:///project/docs/guava.md) as asked.".into(),
        ),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Update the docs", cx))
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
            editor.set_text("guava", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_source_ranges()),
        vec![14..19],
        "only the link label renders, so the destination must not match",
    );

    thread.read_with(cx, |thread, cx| {
        let markdown = thread
            .entries()
            .iter()
            .find_map(|entry| match entry {
                AgentThreadEntry::AssistantMessage(message) => {
                    message.chunks.iter().find_map(|chunk| match chunk {
                        AssistantMessageChunk::Message { block, .. } => block.markdowns().next(),
                        AssistantMessageChunk::Thought { .. } => None,
                    })
                }
                _ => None,
            })
            .expect("assistant message should have markdown");

        assert_eq!(
            markdown.read(cx).search_highlights(),
            &[14..19],
            "should only highlight the link label"
        );
    });
}

#[gpui::test]
async fn test_thread_search_includes_expanded_thinking_blocks(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk::new(
            "Hidden papaya reasoning.".into(),
        )),
        acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk::new(
            acp_v1::ContentBlock::Resource(acp_v1::EmbeddedResource::new(
                acp_v1::EmbeddedResourceResource::TextResourceContents(
                    acp_v1::TextResourceContents::new(
                        "A second hidden papaya.",
                        "thought://details",
                    )
                    .mime_type("text/markdown".to_string()),
                ),
            )),
        )),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
            "Final answer without that fruit.".into(),
        )),
    ]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Think this through", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let (assistant_entry_ix, thought_chunk_ix) = thread.read_with(cx, |thread, _| {
        thread
            .entries()
            .iter()
            .enumerate()
            .find_map(|(entry_ix, entry)| match entry {
                AgentThreadEntry::AssistantMessage(message) => message
                    .chunks
                    .iter()
                    .position(|chunk| matches!(chunk, AssistantMessageChunk::Thought { .. }))
                    .map(|chunk_ix| (entry_ix, chunk_ix)),
                _ => None,
            })
            .expect("assistant thought chunk should exist")
    });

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
        "collapsed thinking content should not be searched",
    );

    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, cx| {
            state.toggle_thinking_block_expansion((assistant_entry_ix, thought_chunk_ix), cx);
        });
    });
    bar.update_in(cx, |bar, window, cx| {
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        2,
        "every Markdown leaf in expanded thinking content should be searchable",
    );
}
