use super::*;

#[gpui::test]
async fn test_keyed_messages_keep_first_seen_order_across_interleaved_updates(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let updates = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let updates = updates.clone();
            move |_, event, _| match event {
                AcpThreadEvent::NewEntry => updates.borrow_mut().push(None),
                AcpThreadEvent::EntryUpdated(index) => updates.borrow_mut().push(Some(*index)),
                _ => {}
            }
        })
    });

    thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("shared").content(vec!["question".into()]),
                cx,
            )
            .expect("user");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new("old answer".into(), "shared"),
                cx,
            )
            .expect("answer chunk");
        thread
            .upsert_tool_call(acp_v1::ToolCall::new("tool", "Read file"), cx)
            .expect("tool");
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("shared").content(vec!["thinking".into()]),
                cx,
            )
            .expect("thought");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("later").content(vec!["later answer".into()]),
                cx,
            )
            .expect("later answer");
    });
    cx.run_until_parked();
    assert_eq!(&*updates.borrow(), &[None, None, None, None, Some(3)]);
    updates.borrow_mut().clear();

    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("shared").content(vec!["new ".into(), "answer".into()]),
                cx,
            )
            .expect("replace historical answer");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" tail".into(), "shared"),
                cx,
            )
            .expect("append to replacement");
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("shared").content(None::<Vec<acp_v2::ContentBlock>>),
                cx,
            )
            .expect("clear historical user");
        thread
            .append_message_chunk(
                MessageKind::User,
                acp_v2::ContentChunk::new("new question".into(), "shared"),
                cx,
            )
            .expect("append after clear");
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("shared").content(vec!["revised thought".into()]),
                cx,
            )
            .expect("replace thought");
        thread.flush_streaming_text(cx);

        let [
            AgentThreadEntry::UserMessage(user),
            AgentThreadEntry::AssistantMessage(answer),
            AgentThreadEntry::ToolCall(tool),
            AgentThreadEntry::AssistantMessage(later),
        ] = thread.entries()
        else {
            panic!("updates must retain first-seen rows");
        };
        assert_eq!(user.identity, MessageIdentity::Keyed("shared".into()));
        assert_eq!(user.content.source_blocks(), &["new question".into()]);
        assert_eq!(tool.id, acp_v2::ToolCallId::new("tool"));
        let [
            AssistantMessageChunk::Message {
                identity, block, ..
            },
        ] = answer.chunks.as_slice()
        else {
            panic!("one original answer chunk");
        };
        assert_eq!(identity, &MessageIdentity::Keyed("shared".into()));
        assert_eq!(
            block.source_blocks(),
            &["new ".into(), "answer".into(), " tail".into()]
        );
        assert_eq!(block.to_markdown(cx), "new answer tail");
        let [
            AssistantMessageChunk::Thought {
                identity, block, ..
            },
            AssistantMessageChunk::Message {
                identity: later_id,
                block: later_block,
                ..
            },
        ] = later.chunks.as_slice()
        else {
            panic!("thought and later answer must retain their chunk positions");
        };
        assert_eq!(identity, &MessageIdentity::Keyed("shared".into()));
        assert_eq!(block.to_markdown(cx), "revised thought");
        assert_eq!(later_id, &MessageIdentity::Keyed("later".into()));
        assert_eq!(later_block.to_markdown(cx), "later answer");
    });
    cx.run_until_parked();
    assert_eq!(
        &*updates.borrow(),
        &[Some(1), Some(1), Some(0), Some(0), Some(3)]
    );
}

#[gpui::test]
async fn test_keyed_message_patches_keep_metadata_scopes_and_tristate_fields(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for kind in [
        MessageKind::User,
        MessageKind::Assistant,
        MessageKind::Thought,
        MessageKind::Session,
    ] {
        let thread = new_test_thread(cx).await;
        let original = json!([{"type": "text", "text": "original", "_meta": {"block": true}}]);
        let replacement = json!([{"type": "text", "text": "replacement"}]);
        for (patch, expected_content, expected_meta) in [
            (json!({"messageId": "patch"}), json!([]), json!(null)),
            (
                json!({"messageId": "patch", "content": original, "_meta": {"message": true}}),
                original.clone(),
                json!({"message": true}),
            ),
            (
                json!({"messageId": "patch"}),
                original.clone(),
                json!({"message": true}),
            ),
            (
                json!({"messageId": "patch", "_meta": null}),
                original.clone(),
                json!(null),
            ),
            (
                json!({"messageId": "patch", "_meta": {}}),
                original.clone(),
                json!({}),
            ),
            (
                json!({"messageId": "patch", "content": replacement}),
                replacement,
                json!({}),
            ),
            (
                json!({"messageId": "patch", "content": null}),
                json!([]),
                json!({}),
            ),
            (
                json!({"messageId": "patch", "_meta": null}),
                json!([]),
                json!(null),
            ),
            (
                json!({"messageId": "patch", "content": original, "_meta": {"restored": true}}),
                original,
                json!({"restored": true}),
            ),
            (
                json!({"messageId": "patch", "content": []}),
                json!([]),
                json!({"restored": true}),
            ),
        ] {
            thread.update(cx, |thread, cx| {
                match kind {
                    MessageKind::User => thread.upsert_user_message(
                        serde_json::from_value(patch).expect("user patch"),
                        cx,
                    ),
                    MessageKind::Assistant => thread.upsert_assistant_message(
                        serde_json::from_value(patch).expect("assistant patch"),
                        cx,
                    ),
                    MessageKind::Thought => thread
                        .upsert_thought(serde_json::from_value(patch).expect("thought patch"), cx),
                    MessageKind::Session => thread.upsert_session_message(
                        serde_json::from_value(patch).expect("session message patch"),
                        cx,
                    ),
                }
                .expect("apply patch");
                let (identity, content, meta) = only_keyed_message(thread);
                assert_eq!(identity, &MessageIdentity::Keyed("patch".into()));
                assert_eq!(
                    serde_json::to_value(content.source_blocks()).expect("source JSON"),
                    expected_content,
                    "{kind:?}",
                );
                assert_eq!(
                    serde_json::to_value(meta).expect("metadata JSON"),
                    expected_meta,
                    "{kind:?}",
                );
            });
        }
        thread.update(cx, |thread, cx| {
            let block = acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("chunk")
                    .meta(acp_v2::Meta::from_iter([("block".into(), json!(true))])),
            );
            append_keyed_chunk(
                thread,
                kind,
                acp_v2::ContentChunk::new(block.clone(), "patch")
                    .meta(acp_v2::Meta::from_iter([("envelope".into(), json!(true))])),
                cx,
            )
            .expect("append scoped metadata");
            let (_, content, meta) = only_keyed_message(thread);
            assert_eq!(content.source_blocks(), &[block]);
            assert_eq!(
                meta,
                &Some(acp_v2::Meta::from_iter([("restored".into(), json!(true))]))
            );
        });
    }
}
