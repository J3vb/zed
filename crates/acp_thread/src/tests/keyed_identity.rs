use super::*;

#[gpui::test]
async fn test_keyed_message_ids_are_scoped_by_kind_and_separate_from_legacy(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("shared").content(vec!["keyed".into()]),
                cx,
            )
            .expect("keyed message");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" buffered".into(), "shared"),
                cx,
            )
            .expect("pending keyed text");
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("shared")
                    .content(vec!["thought".into()])
                    .meta(acp_v2::Meta::from_iter([("kind".into(), json!("thought"))])),
                cx,
            )
            .expect("thought has a separate ID space");
        thread
            .append_message_chunk(
                MessageKind::Thought,
                acp_v2::ContentChunk::new(" tail".into(), "shared"),
                cx,
            )
            .expect("buffered thought");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("shared")
                    .content(vec!["replacement".into()])
                    .meta(acp_v2::Meta::from_iter([(
                        "kind".into(),
                        json!("assistant"),
                    )])),
                cx,
            )
            .expect("replace message without replacing the same-ID thought");
        assert_eq!(
            thread
                .streaming_text_buffer
                .as_ref()
                .expect("thought buffer survives message replacement")
                .cursor
                .pending_bytes,
            " tail".len()
        );
    });

    thread.update(cx, |thread, cx| {
        for chunk in [
            acp_v1::ContentChunk::new("legacy ".into()),
            acp_v1::ContentChunk::new("tail".into()).message_id("shared"),
        ] {
            thread
                .handle_session_update(acp_v1::SessionUpdate::AgentMessageChunk(chunk), cx)
                .expect("legacy chunk");
        }
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" again".into(), "shared"),
                cx,
            )
            .expect("keyed append does not target legacy tail");
        thread.flush_streaming_text(cx);
        let [AgentThreadEntry::AssistantMessage(message)] = thread.entries() else {
            panic!("one assistant row");
        };
        let [
            AssistantMessageChunk::Message {
                identity,
                block,
                meta,
            },
            AssistantMessageChunk::Thought {
                identity: thought_id,
                block: thought,
                meta: thought_meta,
            },
            AssistantMessageChunk::Message {
                identity: legacy_id,
                block: legacy_block,
                ..
            },
        ] = message.chunks.as_slice()
        else {
            panic!("separate keyed and legacy chunks");
        };
        assert_eq!(identity, &MessageIdentity::Keyed("shared".into()));
        assert_eq!(block.to_markdown(cx), "replacement again");
        assert_eq!(
            meta.as_ref().and_then(|meta| meta.get("kind")),
            Some(&json!("assistant"))
        );
        assert_eq!(thought_id, identity);
        assert_eq!(thought.to_markdown(cx), "thought tail");
        assert_eq!(
            thought_meta.as_ref().and_then(|meta| meta.get("kind")),
            Some(&json!("thought"))
        );
        assert_eq!(legacy_id, &MessageIdentity::Legacy(Some("shared".into())));
        assert_eq!(legacy_block.to_markdown(cx), "legacy tail");

        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("shared").content(vec!["keyed user".into()]),
                cx,
            )
            .expect("user has a separate ID space");
        for chunk in [
            acp_v1::ContentChunk::new("legacy ".into()),
            acp_v1::ContentChunk::new("user".into()).message_id("shared"),
        ] {
            thread
                .handle_session_update(acp_v1::SessionUpdate::UserMessageChunk(chunk), cx)
                .expect("legacy user chunk");
        }
        let [
            AgentThreadEntry::AssistantMessage(_),
            AgentThreadEntry::UserMessage(keyed),
            AgentThreadEntry::UserMessage(legacy),
        ] = thread.entries()
        else {
            panic!("legacy user chunks must not merge into keyed user");
        };
        assert_eq!(keyed.identity, MessageIdentity::Keyed("shared".into()));
        assert_eq!(keyed.content.to_markdown(cx), "keyed user");
        assert_eq!(
            legacy.identity,
            MessageIdentity::Legacy(Some("shared".into()))
        );
        assert_eq!(legacy.content.to_markdown(cx), "legacy user");
    });
}

#[gpui::test]
async fn test_keyed_messages_can_reuse_removed_ids_after_rewind(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let client_id = ClientUserMessageId::new();
    let old_markdown = thread.update(cx, |thread, cx| {
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("reuse").content(vec!["kept thought".into()]),
                cx,
            )
            .expect("retained same-ID thought");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("kept").content(vec!["kept".into()]),
                cx,
            )
            .expect("retained prefix");
        thread.push_user_content_block(Some(client_id.clone()), "prompt".into(), cx);
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("reuse").content(vec!["old".into()]),
                cx,
            )
            .expect("old keyed answer");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" pending".into(), "reuse"),
                cx,
            )
            .expect("buffered old answer");
        thread
            .streaming_text_buffer
            .as_ref()
            .expect("buffer")
            .target
            .markdown
            .clone()
    });
    let rewind = thread.update(cx, |thread, cx| {
        let rewind = thread.rewind(client_id, cx);
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" late".into(), "reuse"),
                cx,
            )
            .expect("update before rewind settles");
        rewind
    });
    rewind.await.expect("rewind");
    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries().len(), 1);
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(old_markdown.read(cx).source(), "old pending late");
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("reuse").content(vec!["fresh user".into()]),
                cx,
            )
            .expect("removed ID may identify a new kind");
        let [
            AgentThreadEntry::AssistantMessage(retained),
            AgentThreadEntry::UserMessage(message),
        ] = thread.entries()
        else {
            panic!("prefix plus fresh record");
        };
        assert_eq!(message.identity, MessageIdentity::Keyed("reuse".into()));
        assert_eq!(message.content.to_markdown(cx), "fresh user");
        assert_eq!(message.meta, None);
        assert_eq!(test_message_content(thread, 0).to_markdown(cx), "kept");
        let Some(AssistantMessageChunk::Thought { block, .. }) = retained.chunks.first() else {
            panic!("retained thought");
        };
        assert_eq!(block.to_markdown(cx), "kept thought");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("reuse").content(vec!["fresh answer".into()]),
                cx,
            )
            .expect("removed assistant ID may be reused independently");
        assert_eq!(thread.entries().len(), 3);
        assert_eq!(
            test_message_content(thread, 2).to_markdown(cx),
            "fresh answer"
        );
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        old_markdown.read_with(cx, |markdown, _| markdown.source().to_string()),
        "old pending late"
    );
}
