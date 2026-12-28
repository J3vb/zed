use super::*;

#[gpui::test]
async fn test_message_content_preserves_streaming_entities(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("session should be created");

    let source_blocks = [
        "before".into(),
        acp_v2::ContentBlock::Text(
            acp_v2::TextContent::new(" image")
                .meta(acp_v1::Meta::from_iter([("sequence".into(), json!(2))])),
        ),
        message_test_image(),
        "after".into(),
        acp_v2::ContentBlock::Text(
            acp_v2::TextContent::new(" image")
                .meta(acp_v1::Meta::from_iter([("sequence".into(), json!(5))])),
        ),
    ];
    let (before, after, image) = thread.update(cx, |thread, cx| {
        thread.push_assistant_content_block(source_blocks[0].clone(), false, cx);
        let before = thread
            .streaming_content_target(None, false, false)
            .map(|(_, target)| target.markdown)
            .expect("text should have a streaming target");
        thread.push_assistant_content_block(source_blocks[1].clone(), false, cx);
        assert!(thread.streaming_text_buffer.is_some());
        let (content, _) = thread
            .streaming_content_target(None, false, false)
            .expect("buffered text should retain its streaming target");
        assert_eq!(content.source_blocks(), &source_blocks[..2]);
        assert_eq!(before.read(cx).source(), "before");

        thread.push_assistant_content_block(source_blocks[2].clone(), false, cx);
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(before.read(cx).source(), "before image");
        assert!(
            thread
                .streaming_content_target(None, false, false)
                .is_none()
        );

        thread.push_assistant_content_block(source_blocks[3].clone(), false, cx);
        let after = thread
            .streaming_content_target(None, false, false)
            .map(|(_, target)| target.markdown)
            .expect("text after an image should have its own streaming target");
        assert_ne!(before.entity_id(), after.entity_id());
        thread.push_assistant_content_block(source_blocks[4].clone(), false, cx);
        assert_eq!(after.read(cx).source(), "after");
        assert_eq!(
            thread
                .streaming_text_buffer
                .as_ref()
                .expect("streaming text")
                .target
                .markdown,
            after,
        );

        let [AgentThreadEntry::AssistantMessage(message)] = thread.entries() else {
            panic!("expected one assistant message");
        };
        let [AssistantMessageChunk::Message { block, .. }] = message.chunks.as_slice() else {
            panic!("expected one message chunk");
        };
        assert_eq!(block.source_blocks(), source_blocks);
        let render_blocks = block.blocks().collect::<Vec<_>>();
        let [_, image_block, _] = render_blocks.as_slice() else {
            panic!("expected text, image, text");
        };
        let (image, _) = image_block.image().expect("expected image");
        (before, after, image.clone())
    });

    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();

    thread.read_with(cx, |thread, cx| {
        assert_eq!(after.read(cx).source(), "after image");
        let [AgentThreadEntry::AssistantMessage(message)] = thread.entries() else {
            panic!("expected one assistant message");
        };
        let [AssistantMessageChunk::Message { block, .. }] = message.chunks.as_slice() else {
            panic!("expected one message chunk");
        };
        assert_eq!(block.source_blocks(), source_blocks);
        let render_blocks = block.blocks().collect::<Vec<_>>();
        let [first, current_image, last] = render_blocks.as_slice() else {
            panic!("expected text, image, text");
        };
        assert_eq!(first.markdown(), Some(&before));
        assert_eq!(last.markdown(), Some(&after));
        assert!(Arc::ptr_eq(&image, current_image.image().expect("image").0));
    });

    let whole = cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let mut content = MessageContent::default();
        for chunk in [
            "before image".into(),
            message_test_image(),
            "after image".into(),
        ] {
            content.append(chunk, &language_registry, PathStyle::local(), cx);
        }
        content.to_markdown(cx)
    });
    thread.read_with(cx, |thread, cx| {
        assert_eq!(
            thread.to_markdown(cx),
            format!("## Assistant\n\n{whole}\n\n")
        );
    });

    for (content, preview) in [
        (
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::TextResourceContents(
                    acp_v2::TextResourceContents::new("Resource preview", "tool://preview")
                        .mime_type("text/markdown".to_string()),
                ),
            )),
            "Resource preview",
        ),
        (
            acp_v2::ContentBlock::Audio(acp_v2::AudioContent::new(
                "private-audio-data",
                "audio/wav",
            )),
            "Audio content is not supported.",
        ),
    ] {
        thread.update(cx, |thread, cx| {
            thread.push_assistant_content_block(content, false, cx);
            assert!(
                thread
                    .streaming_content_target(None, false, false)
                    .is_none()
            );
            let Some(AgentThreadEntry::AssistantMessage(message)) = thread.entries().last() else {
                panic!("expected assistant output");
            };
            let Some(AssistantMessageChunk::Message { block, .. }) = message.chunks.last() else {
                panic!("expected message content");
            };
            let preview_markdown = block
                .blocks()
                .last()
                .and_then(|block| block.markdown())
                .expect("Markdown-backed non-text content")
                .clone();
            thread.push_assistant_content_block("Following".into(), false, cx);
            let target = thread
                .streaming_content_target(None, false, false)
                .map(|(_, target)| target.markdown)
                .expect("new text target");
            assert_ne!(target, preview_markdown);
            thread.push_assistant_content_block(" text".into(), false, cx);
            thread.flush_streaming_text(cx);
            assert_eq!(target.read(cx).source(), "Following text");
            assert_eq!(preview_markdown.read(cx).source(), preview);
        });
    }

    let (streamed, expected) = thread.update(cx, |thread, cx| {
        let path_style = thread.project.read(cx).path_style(cx);
        let languages = thread.project.read(cx).languages().clone();
        let uri = "file:///project/report.md";
        let link = acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new("report", uri));
        let expected = format!(
            "{}\n## Details\n",
            ContentBlock::resource_link_md(uri, path_style),
        );
        let mut direct = MessageContent::new(link.clone(), &languages, path_style, cx);
        direct.append("## Details\n".into(), &languages, path_style, cx);
        assert_eq!(direct.to_markdown(cx), expected);

        thread.push_user_content_block(None, "Next response".into(), cx);
        thread.push_assistant_content_block(link, false, cx);
        let target = thread
            .streaming_content_target(None, false, false)
            .map(|(_, target)| target.markdown)
            .expect("leading link should retain its Markdown entity");
        thread.push_assistant_content_block("## Det".into(), false, cx);
        thread.push_assistant_content_block("ails\n".into(), false, cx);
        assert_eq!(
            thread
                .streaming_text_buffer
                .as_ref()
                .expect("buffered text")
                .target
                .markdown,
            target,
        );
        (target, expected)
    });
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    streamed.read_with(cx, |markdown, _| assert_eq!(markdown.source(), &expected));
}

#[gpui::test]
async fn test_message_content_preserves_prompt_mentions_and_raw_chunks(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("session should be created");
    let chunks = vec![
        "read ".into(),
        acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::TextResourceContents(
                acp_v2::TextResourceContents::new(
                    "attached file contents",
                    "https://example.com/file",
                ),
            ),
        )),
        " and ".into(),
        acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
            "link",
            "https://example.com/link",
        )),
        message_test_image(),
    ];

    thread.update(cx, |thread, cx| {
        for chunk in &chunks {
            thread.push_user_content_block(None, chunk.clone(), cx);
        }
        let [AgentThreadEntry::UserMessage(message)] = thread.entries() else {
            panic!("expected one user message");
        };
        assert_eq!(message.content.source_blocks(), chunks);
        assert!(matches!(
            message
                .content
                .blocks()
                .map(|block| block.render)
                .collect::<Vec<_>>()
                .as_slice(),
            [RenderBlock::Markdown { .. }, RenderBlock::Image { .. }]
        ));
        let expected = format!(
            "read {} and {}\n\n`Image`",
            ContentBlock::resource_link_md("https://example.com/file", PathStyle::local()),
            ContentBlock::resource_link_md("https://example.com/link", PathStyle::local()),
        );
        assert_eq!(message.content.to_markdown(cx), expected);
        assert!(
            !message
                .content
                .to_markdown(cx)
                .contains("attached file contents")
        );
    });
}

#[test]
fn text_resource_markdown_uses_mime_type_for_code_blocks() {
    let shell = acp_v2::TextResourceContents::new("echo 'hello from exec test'", "tool://preview")
        .mime_type("text/x-shellscript".to_string());
    assert_eq!(
        ContentBlock::text_resource_markdown(&shell),
        "```sh\necho 'hello from exec test'\n```"
    );

    let markdown = acp_v2::TextResourceContents::new("**approval** requested", "tool://preview")
        .mime_type("text/markdown".to_string());
    assert_eq!(
        ContentBlock::text_resource_markdown(&markdown),
        "**approval** requested"
    );

    let plain = acp_v2::TextResourceContents::new("plain preview", "tool://preview")
        .mime_type("text/plain".to_string());
    assert_eq!(
        ContentBlock::text_resource_markdown(&plain),
        "```\nplain preview\n```"
    );

    let cpp = acp_v2::TextResourceContents::new("int main() {}", "tool://preview")
        .mime_type("text/x-c++; charset=utf-8".to_string());
    assert_eq!(
        ContentBlock::text_resource_markdown(&cpp),
        "```cpp\nint main() {}\n```"
    );

    let untyped = acp_v2::TextResourceContents::new("# plain preview", "tool://preview");
    assert_eq!(
        ContentBlock::text_resource_markdown(&untyped),
        "```\n# plain preview\n```"
    );
}
