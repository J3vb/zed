use super::*;

#[gpui::test]
async fn test_completed_turn_reclaims_source_capacity_without_changing_content(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let text = acp_v2::ContentBlock::Text(
        acp_v2::TextContent::new("before")
            .meta(acp_v2::Meta::from_iter([("sequence".into(), json!(1))])),
    );
    let image = message_test_image();

    thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, "older user".into(), cx);
        thread.push_assistant_content_block("older reply".into(), false, cx);
        thread.push_user_content_block(None, "prompt".into(), cx);
        for index in [0, 2] {
            test_message_content_mut(thread, index)
                .source_blocks
                .reserve(32);
        }
    });
    let (complete, request) = start_test_turn(&thread, cx);
    let (markdown, rendered_image) = thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, " continuation".into(), cx);
        thread.push_assistant_content_block(image.clone(), false, cx);
        thread.push_assistant_content_block(text.clone(), false, cx);
        thread.push_assistant_content_block(" buffered".into(), false, cx);
        assert!(thread.streaming_text_buffer.is_some());
        let content = test_message_content(thread, 3);
        let markdown = content
            .blocks()
            .find_map(|block| block.markdown().cloned())
            .expect("assistant text");
        assert_eq!(markdown.read(cx).source(), "before");
        let rendered_image = content
            .blocks()
            .find_map(|block| block.image().map(|(image, _)| image.clone()))
            .expect("assistant image");
        for index in [2, 3] {
            test_message_content_mut(thread, index)
                .source_blocks
                .reserve(32);
        }
        for index in [0, 2, 3] {
            let content = test_message_content(thread, index);
            assert!(content.source_blocks.capacity() > content.source_blocks.len());
        }
        (markdown, rendered_image)
    });

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    thread.read_with(cx, |thread, cx| {
        let older = test_message_content(thread, 0);
        assert!(older.source_blocks.capacity() > older.source_blocks.len());
        assert_eq!(older.source_blocks(), &["older user".into()]);
        let user = test_message_content(thread, 2);
        assert_eq!(user.source_blocks.capacity(), user.source_blocks.len());
        assert_eq!(
            user.source_blocks(),
            &["prompt".into(), " continuation".into()]
        );
        let assistant = test_message_content(thread, 3);
        assert_eq!(
            assistant.source_blocks.capacity(),
            assistant.source_blocks.len()
        );
        assert_eq!(
            assistant.source_blocks(),
            &[image.clone(), text.clone(), " buffered".into()]
        );
        assert_eq!(
            assistant.blocks().find_map(|block| block.markdown()),
            Some(&markdown)
        );
        assert_eq!(markdown.read(cx).source(), "before buffered");
        assert!(assistant.blocks().any(|block| {
            block
                .image()
                .is_some_and(|(image, _)| Arc::ptr_eq(image, &rendered_image))
        }));
    });

    thread.update(cx, |thread, cx| {
        thread.push_assistant_content_block(" after".into(), false, cx);
        let assistant = test_message_content(thread, 3);
        assert_eq!(
            assistant.source_blocks(),
            &[
                image.clone(),
                text.clone(),
                " buffered".into(),
                " after".into()
            ]
        );
        assert_eq!(
            assistant.blocks().find_map(|block| block.markdown()),
            Some(&markdown)
        );
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    markdown.read_with(cx, |markdown, _| {
        assert_eq!(markdown.source(), "before buffered after");
    });
}

#[gpui::test]
async fn test_cancelled_turn_reclaims_source_capacity_before_backend_finishes(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, "prompt".into(), cx);
        thread.push_assistant_content_block("reply".into(), false, cx);
        thread.push_assistant_content_block(" pending".into(), false, cx);
        for index in [0, 1] {
            test_message_content_mut(thread, index)
                .source_blocks
                .reserve(32);
            let content = test_message_content(thread, index);
            assert!(content.source_blocks.capacity() > content.source_blocks.len());
        }
    });
    let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
    thread.read_with(cx, |thread, cx| {
        for index in [0, 1] {
            let content = test_message_content(thread, index);
            assert_eq!(
                content.source_blocks.capacity(),
                content.source_blocks.len()
            );
        }
        assert_eq!(
            test_message_content(thread, 0).source_blocks(),
            &["prompt".into()]
        );
        assert_eq!(
            test_message_content(thread, 1).source_blocks(),
            &["reply".into(), " pending".into()]
        );
        assert_eq!(
            test_message_content(thread, 1).to_markdown(cx),
            "reply pending"
        );
    });
    complete
        .send(Ok(acp_v1::PromptResponse::new(
            acp_v1::StopReason::Cancelled,
        )))
        .expect("backend should still be running");
    cancel.await.expect("cancellation succeeds");
    request.await.expect("turn should complete");
}

pub(super) fn test_message_content(thread: &AcpThread, entry_index: usize) -> &MessageContent {
    match thread.entries.get(entry_index).expect("message entry") {
        AgentThreadEntry::UserMessage(message) => &message.content,
        AgentThreadEntry::AssistantMessage(message) => {
            let Some(AssistantMessageChunk::Message { block, .. }) = message.chunks.last() else {
                panic!("expected assistant message chunk");
            };
            block
        }
        _ => panic!("expected message entry"),
    }
}

pub(super) fn test_message_content_mut(
    thread: &mut AcpThread,
    entry_index: usize,
) -> &mut MessageContent {
    match thread.entries.get_mut(entry_index).expect("message entry") {
        AgentThreadEntry::UserMessage(message) => &mut message.content,
        AgentThreadEntry::AssistantMessage(message) => {
            let Some(AssistantMessageChunk::Message { block, .. }) = message.chunks.last_mut()
            else {
                panic!("expected assistant message chunk");
            };
            block
        }
        _ => panic!("expected message entry"),
    }
}
