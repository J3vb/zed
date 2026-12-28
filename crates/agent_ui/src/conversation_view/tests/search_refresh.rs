use super::*;

#[gpui::test]
async fn test_thread_search_refreshes_older_keyed_assistant_snapshot(cx: &mut TestAppContext) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.upsert_assistant_message(
                acp_v2::AgentMessage::new("older-answer").content(vec![
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new("Old papaya answer")),
                ]),
                cx,
            )
        })
        .expect("initial keyed answer");
    cx.run_until_parked();
    thread
        .update(cx, |thread, cx| {
            thread.upsert_user_message(
                acp_v2::UserMessage::new("later-user").content(vec![acp_v2::ContentBlock::Text(
                    acp_v2::TextContent::new("Later question"),
                )]),
                cx,
            )
        })
        .expect("later keyed user message");
    cx.run_until_parked();

    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();
    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search bar");
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("papaya", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(bar.read_with(cx, |bar, _| bar.match_count()), 1);

    thread
        .update(cx, |thread, cx| {
            thread.upsert_assistant_message(
                acp_v2::AgentMessage::new("older-answer").content(vec![
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new("New mango answer")),
                ]),
                cx,
            )
        })
        .expect("replace older assistant snapshot");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "old content should disappear from search without changing the query",
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.entries().len(),
            2,
            "snapshot must update the older row"
        );
        assert!(matches!(
            thread.entries().first(),
            Some(AgentThreadEntry::AssistantMessage(_))
        ));
        assert!(matches!(
            thread.entries().get(1),
            Some(AgentThreadEntry::UserMessage(_))
        ));
    });

    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        1,
        "replacement content in the older row should be searchable",
    );

    thread
        .update(cx, |thread, cx| {
            thread.upsert_assistant_message(
                acp_v2::AgentMessage::new("older-answer")
                    .content(None::<Vec<acp_v2::ContentBlock>>),
                cx,
            )
        })
        .expect("clear older assistant snapshot");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        0,
        "cleared snapshot should remove the replacement match",
    );
}

/// Regression test for re-entering `ThreadView` during search navigation.
#[gpui::test]
async fn test_thread_search_select_next_from_thread_view_update_does_not_panic(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Banana banana banana, the banana fits the banana bread.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Need banana help", cx))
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

    let initial_match_count = bar.read_with(cx, |bar, _| bar.match_count());
    assert!(
        initial_match_count >= 2,
        "setup precondition: expected at least 2 matches, got {}",
        initial_match_count,
    );

    thread_view.update_in(cx, |view, window, cx| {
        let bar = view
            .thread_search_bar
            .clone()
            .expect("bar should still be set");
        bar.update(cx, |bar, cx| {
            bar.select_next_match(
                &super::super::thread_search_bar::SelectNextThreadMatch,
                window,
                cx,
            );
        });
    });
    cx.run_until_parked();

    let active_after = bar.read_with(cx, |bar, _| bar.active_match_index());
    assert_eq!(
        active_after,
        Some(1),
        "select_next_match should have advanced from match 0 to match 1",
    );
}
