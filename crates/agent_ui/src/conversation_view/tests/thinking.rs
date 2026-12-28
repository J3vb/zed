use super::*;

#[gpui::test]
async fn test_keyed_updates_preserve_unchanged_thought_scroll_position(cx: &mut TestAppContext) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(vec!["answer".into()]),
                cx,
            )
            .expect("answer");
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("thought").content(vec!["thought".into()]),
                cx,
            )
            .expect("thought");
    });
    cx.run_until_parked();
    let handle = thread_view.read_with(cx, |view, cx| {
        view.entry_view_state
            .read(cx)
            .entry(0)
            .and_then(|entry| entry.scroll_handle_for_assistant_message_chunk(1))
            .expect("thought scroll handle")
    });
    struct ThoughtScrollView(gpui::ScrollHandle);
    impl Render for ThoughtScrollView {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("thought-scroll-test")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.0)
                .child(div().h(px(300.)).w_full())
        }
    }
    let draw = |cx: &mut VisualTestContext| {
        cx.draw(point(px(0.), px(0.)), size(px(100.), px(100.)), |_, cx| {
            cx.new(|_| ThoughtScrollView(handle.clone()))
                .into_any_element()
        });
    };
    draw(cx);
    assert_eq!(handle.offset().y, px(-200.));
    handle.set_offset(point(px(0.), px(-40.)));
    draw(cx);
    assert_eq!(handle.offset().y, px(-40.));

    for update_other_message in [false, true] {
        thread
            .update(cx, |thread, cx| {
                if update_other_message {
                    thread.upsert_assistant_message(
                        acp_v2::AgentMessage::new("answer").content(vec!["new answer".into()]),
                        cx,
                    )
                } else {
                    thread.upsert_thought(
                        acp_v2::AgentThought::new("thought").meta(acp_v2::Meta::from_iter([(
                            "label".into(),
                            serde_json::json!("new"),
                        )])),
                        cx,
                    )
                }
            })
            .expect("update without changing thought content");
        cx.run_until_parked();
        draw(cx);
        assert_eq!(handle.offset().y, px(-40.));
    }

    thread
        .update(cx, |thread, cx| {
            thread.upsert_thought(
                acp_v2::AgentThought::new("thought").content(vec!["thought".into()]),
                cx,
            )
        })
        .expect("identical thought snapshot");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(handle.offset().y, px(-40.));

    thread
        .update(cx, |thread, cx| {
            thread.upsert_thought(
                acp_v2::AgentThought::new("thought").content(vec!["new thought".into()]),
                cx,
            )
        })
        .expect("changed thought content still follows the bottom");
    cx.run_until_parked();
    draw(cx);
    assert_eq!(handle.offset().y, px(-200.));
}

#[gpui::test]
async fn test_keyed_thought_snapshot_keeps_expansion_on_original_chunk(cx: &mut TestAppContext) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.upsert_thought(
                acp_v2::AgentThought::new("first-thought").content(vec![
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new("Old papaya thought")),
                ]),
                cx,
            )
        })
        .expect("initial keyed thought");
    cx.run_until_parked();
    thread
        .update(cx, |thread, cx| {
            thread.upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(vec![acp_v2::ContentBlock::Text(
                    acp_v2::TextContent::new("Final answer"),
                )]),
                cx,
            )
        })
        .expect("initial keyed answer");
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
            editor.set_text("mango", window, cx);
        });
        bar.update_matches(window, cx);
    });
    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, cx| {
            state.toggle_thinking_block_expansion((0, 0), cx);
        });
    });
    cx.run_until_parked();

    thread
        .update(cx, |thread, cx| {
            thread.upsert_thought(
                acp_v2::AgentThought::new("first-thought").content(vec![
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new("New mango thought")),
                ]),
                cx,
            )?;
            thread.upsert_thought(
                acp_v2::AgentThought::new("second-thought").content(vec![
                    acp_v2::ContentBlock::Text(acp_v2::TextContent::new("Another thought")),
                ]),
                cx,
            )
        })
        .expect("replace original thought and add another");
    cx.run_until_parked();
    cx.executor()
        .advance_clock(super::super::thread_search_bar::SEARCH_UPDATE_DEBOUNCE * 2);
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        let Some(AgentThreadEntry::AssistantMessage(message)) = thread.entries().first() else {
            panic!("assistant entry should remain at its first position");
        };
        assert_eq!(message.chunks.len(), 3);
        assert!(matches!(
            message.chunks.first(),
            Some(AssistantMessageChunk::Thought { .. })
        ));
        assert!(matches!(
            message.chunks.get(1),
            Some(AssistantMessageChunk::Message { .. })
        ));
        assert!(matches!(
            message.chunks.get(2),
            Some(AssistantMessageChunk::Thought { .. })
        ));
    });
    thread_view.read_with(cx, |view, cx| {
        assert!(
            view.entry_view_state
                .read(cx)
                .thinking_block_state((0, 0), cx)
                .0,
            "the replaced thought must retain its expansion",
        );
    });
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        1,
        "replacement content in the original expanded thought should be searchable",
    );
}
