use super::*;

#[gpui::test]
async fn test_message_doesnt_send_if_empty(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("", window, cx);
    });

    let thread = cx.read(|cx| {
        conversation_view
            .read(cx)
            .active_thread()
            .unwrap()
            .read(cx)
            .thread
            .clone()
    });
    let entries_before = cx.read(|cx| thread.read(cx).entries().len());

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| {
        view.send(window, cx);
    });
    cx.run_until_parked();

    let entries_after = cx.read(|cx| thread.read(cx).entries().len());
    assert_eq!(
        entries_before, entries_after,
        "No message should be sent when editor is empty"
    );
}

#[gpui::test]
async fn test_focused_read_only_keyed_user_message_refreshes_supported_snapshot(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v2::schema as acp_v2;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.upsert_user_message(
                acp_v2::UserMessage::new("keyed-user").content(vec![acp_v2::ContentBlock::Text(
                    acp_v2::TextContent::new("Original text"),
                )]),
                cx,
            )
        })
        .expect("initial keyed user message");
    cx.run_until_parked();

    let editor = thread_view.read_with(cx, |view, cx| {
        view.entry_view_state
            .read(cx)
            .entry(0)
            .and_then(|entry| entry.message_editor())
            .cloned()
            .expect("keyed user message editor")
    });
    editor.read_with(cx, |editor, cx| {
        assert!(editor.editor().read(cx).read_only(cx));
    });
    assert_eq!(
        editor.update(cx, |editor, cx| editor.text(cx)),
        "Original text"
    );
    cx.focus(&editor);
    editor.update_in(cx, |editor, window, cx| {
        assert!(editor.focus_handle(cx).is_focused(window));
    });

    thread
        .update(cx, |thread, cx| {
            thread.upsert_user_message(
                acp_v2::UserMessage::new("keyed-user").content(vec![acp_v2::ContentBlock::Text(
                    acp_v2::TextContent::new("Replacement text"),
                )]),
                cx,
            )
        })
        .expect("replace keyed user message");
    cx.run_until_parked();

    assert_eq!(thread.read_with(cx, |thread, _| thread.entries().len()), 1);
    assert_eq!(
        editor.update(cx, |editor, cx| editor.text(cx)),
        "Replacement text",
        "a focused read-only editor has no draft to preserve",
    );

    for cleared_content in [None, Some(Vec::new()), Some(vec!["".into()])] {
        thread
            .update(cx, |thread, cx| {
                thread.upsert_user_message(
                    acp_v2::UserMessage::new("keyed-user").content(vec!["Replacement text".into()]),
                    cx,
                )
            })
            .expect("restore source before clearing");
        cx.run_until_parked();
        thread
            .update(cx, |thread, cx| {
                thread.upsert_user_message(
                    acp_v2::UserMessage::new("keyed-user").content(cleared_content),
                    cx,
                )
            })
            .expect("clear keyed source");
        cx.run_until_parked();
        assert_eq!(editor.update(cx, |editor, cx| editor.text(cx)), "");
    }
}

#[gpui::test]
async fn test_keyed_user_metadata_and_identical_snapshots_preserve_selection(
    cx: &mut TestAppContext,
) {
    use agent_client_protocol::v2::schema as acp_v2;
    use multi_buffer::MultiBufferOffset;

    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.upsert_user_message(
                acp_v2::UserMessage::new("keyed-user").content(vec!["Original text".into()]),
                cx,
            )
        })
        .expect("initial keyed user message");
    cx.run_until_parked();
    let editor = thread_view.read_with(cx, |view, cx| {
        view.entry_view_state
            .read(cx)
            .entry(0)
            .and_then(|entry| entry.message_editor())
            .cloned()
            .expect("keyed user message editor")
    });
    cx.focus(&editor);
    for update in [
        acp_v2::UserMessage::new("keyed-user"),
        acp_v2::UserMessage::new("keyed-user").meta(acp_v2::Meta::from_iter([(
            "label".into(),
            serde_json::json!("new"),
        )])),
        acp_v2::UserMessage::new("keyed-user").content(vec!["Original text".into()]),
    ] {
        editor.update_in(cx, |message_editor, window, cx| {
            message_editor.editor().update(cx, |editor, cx| {
                assert!(editor.read_only(cx));
                editor.change_selections(Default::default(), window, cx, |selections| {
                    selections.select_ranges([MultiBufferOffset(0)..MultiBufferOffset(4)]);
                });
            });
        });
        thread
            .update(cx, |thread, cx| thread.upsert_user_message(update, cx))
            .expect("update unchanged user content");
        cx.run_until_parked();
        editor.update(cx, |message_editor, cx| {
            message_editor.editor().update(cx, |editor, cx| {
                let snapshot = editor.display_snapshot(cx);
                assert_eq!(
                    editor
                        .selections
                        .newest::<MultiBufferOffset>(&snapshot)
                        .range(),
                    MultiBufferOffset(0)..MultiBufferOffset(4),
                );
            });
        });
    }
}
