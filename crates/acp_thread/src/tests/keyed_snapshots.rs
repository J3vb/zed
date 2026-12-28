use super::*;

#[gpui::test]
async fn test_keyed_snapshots_supersede_only_their_own_buffered_text(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let original_markdown = thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(vec!["visible".into()]),
                cx,
            )
            .expect("answer");
        for text in ["", "é🦀 pending"] {
            thread
                .append_message_chunk(
                    MessageKind::Assistant,
                    acp_v2::ContentChunk::new(text.into(), "answer"),
                    cx,
                )
                .expect("buffer text");
        }
        only_keyed_message(thread)
            .1
            .markdowns()
            .next()
            .expect("markdown")
            .clone()
    });
    cx.run_until_parked();

    thread.update(cx, |thread, cx| {
        let pending_bytes = thread
            .streaming_text_buffer
            .as_ref()
            .expect("buffer")
            .cursor
            .pending_bytes;
        assert_eq!(pending_bytes, "é🦀 pending".len());
        assert_eq!(original_markdown.read(cx).source(), "visible");
        let content = only_keyed_message(thread).1;
        let source_version = content.source_version();
        let snapshot = content.source_blocks().to_vec();
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer")
                    .meta(acp_v2::Meta::from_iter([("message".into(), json!(true))])),
                cx,
            )
            .expect("metadata update");
        let buffer = thread
            .streaming_text_buffer
            .as_ref()
            .expect("metadata preserves buffer");
        assert_eq!(buffer.cursor.pending_bytes, pending_bytes);
        assert_eq!(buffer.target.markdown, original_markdown);
        assert_eq!(
            only_keyed_message(thread).1.source_version(),
            source_version
        );
        thread
            .upsert_assistant_message(acp_v2::AgentMessage::new("answer").content(snapshot), cx)
            .expect("snapshot identical to source, but ahead of display");
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(original_markdown.read(cx).source(), "visibleé🦀 pending");
        assert_eq!(
            only_keyed_message(thread).1.source_version(),
            source_version
        );
        assert_eq!(
            only_keyed_message(thread).1.markdowns().next(),
            Some(&original_markdown)
        );

        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" superseded".into(), "answer"),
                cx,
            )
            .expect("buffer superseded text");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(vec!["replacement".into()]),
                cx,
            )
            .expect("replace buffered source");
        assert!(thread.streaming_text_buffer.is_none());
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        original_markdown.read_with(cx, |markdown, _| markdown.source().to_string()),
        "replacement"
    );

    let current_markdown = thread.update(cx, |thread, cx| {
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" discarded on clear".into(), "answer"),
                cx,
            )
            .expect("buffer before clear");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(None::<Vec<acp_v2::ContentBlock>>),
                cx,
            )
            .expect("clear buffered message");
        assert!(thread.streaming_text_buffer.is_none());
        assert!(only_keyed_message(thread).1.source_blocks().is_empty());
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new("fresh".into(), "answer"),
                cx,
            )
            .expect("append after clear");
        let current = only_keyed_message(thread)
            .1
            .markdowns()
            .next()
            .expect("fresh markdown")
            .clone();
        assert_ne!(current, original_markdown);

        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("other").content(vec!["other".into()]),
                cx,
            )
            .expect("second keyed record");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" pending".into(), "other"),
                cx,
            )
            .expect("other buffer");
        let other_markdown = thread
            .streaming_text_buffer
            .as_ref()
            .expect("other buffer")
            .target
            .markdown
            .clone();
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("answer").content(vec!["fresh replacement".into()]),
                cx,
            )
            .expect("replace a different record");
        let buffer = thread
            .streaming_text_buffer
            .as_ref()
            .expect("unrelated buffer survives");
        assert_eq!(buffer.target.markdown, other_markdown);
        assert_eq!(buffer.cursor.pending_bytes, " pending".len());
        assert_eq!(other_markdown.read(cx).source(), "other");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" tail".into(), "answer"),
                cx,
            )
            .expect("switch to historical target");
        assert_eq!(other_markdown.read(cx).source(), "other pending");
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(
                    acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
                        "link",
                        "https://example.com",
                    )),
                    "answer",
                ),
                cx,
            )
            .expect("flush before non-text append");
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(
            current.read(cx).source(),
            "fresh replacement tail[@https://example.com/](https://example.com/)"
        );
        thread
            .append_message_chunk(
                MessageKind::Assistant,
                acp_v2::ContentChunk::new(" final".into(), "answer"),
                cx,
            )
            .expect("buffer before cancellation");
        thread.cancel(cx).detach_and_log_err(cx);
        assert!(thread.streaming_text_buffer.is_none());
        current
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(
        original_markdown.read_with(cx, |markdown, _| markdown.source().to_string()),
        "replacement"
    );
    assert_eq!(
        current_markdown.read_with(cx, |markdown, _| markdown.source().to_string()),
        "fresh replacement tail[@https://example.com/](https://example.com/) final",
    );
}
