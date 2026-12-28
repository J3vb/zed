use super::*;

#[gpui::test]
fn test_message_content_snapshot_prompt_and_link_parity(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let path_style = PathStyle::local();
        let resource = acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::TextResourceContents(
                acp_v2::TextResourceContents::new("private contents", "https://example.com/file"),
            ),
        ));
        let link = acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
            "link",
            "https://example.com/link",
        ));
        for prompt in [false, true] {
            let blocks = vec![
                link.clone(),
                "read ".into(),
                resource.clone(),
                " next".into(),
            ];
            let mut appended = MessageContent::default();
            for block in &blocks {
                if prompt {
                    appended.append_prompt(block.clone(), &languages, path_style, cx);
                } else {
                    appended.append(block.clone(), &languages, path_style, cx);
                }
            }
            let mut replaced = MessageContent::default();
            if prompt {
                replaced.replace_prompt(blocks.clone(), &languages, path_style, cx);
            } else {
                replaced.replace(blocks.clone(), &languages, path_style, cx);
            }
            assert_eq!(replaced.source_blocks(), blocks);
            assert_eq!(replaced.to_markdown(cx), appended.to_markdown(cx));
            assert_eq!(replaced.blocks().len(), appended.blocks().len());
            if prompt {
                assert_eq!(replaced.blocks().len(), 1);
                assert!(!replaced.to_markdown(cx).contains("private contents"));
            } else {
                assert_eq!(replaced.blocks().len(), 3);
                assert!(replaced.to_markdown(cx).contains("private contents"));
            }
        }
    });
}

#[gpui::test]
fn test_message_content_preserves_mixed_order(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        for (chunks, expected_kinds, expected_export) in [
            (
                vec!["before".into(), message_test_image()],
                vec!["text", "image"],
                "before\n\n`Image`",
            ),
            (
                vec![message_test_image(), "after".into()],
                vec!["image", "text"],
                "`Image`\n\nafter",
            ),
            (
                vec![message_test_image(), message_test_image()],
                vec!["image", "image"],
                "`Image`\n\n`Image`",
            ),
            (
                vec!["".into(), message_test_image()],
                vec!["image"],
                "`Image`",
            ),
        ] {
            let mut content = MessageContent::default();
            for chunk in chunks {
                content.append(chunk, &language_registry, PathStyle::local(), cx);
            }
            assert_eq!(
                content
                    .blocks()
                    .map(|block| match &block.render {
                        RenderBlock::Markdown { .. } => "text",
                        RenderBlock::Image { .. } => "image",
                        other => panic!("unexpected block {other:?}"),
                    })
                    .collect::<Vec<_>>(),
                expected_kinds,
            );
            assert_eq!(content.to_markdown(cx), expected_export);
            assert!(content.visible_content(cx));
        }
    });
}

#[gpui::test]
fn test_message_content_resources_and_fallbacks(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let mut content = MessageContent::default();
        for chunk in [
            "before".into(),
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::TextResourceContents(
                    acp_v2::TextResourceContents::new("resource text", "tool://preview"),
                ),
            )),
            acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new(
                "link",
                "https://example.com/resource",
            )),
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::BlobResourceContents(
                    acp_v2::BlobResourceContents::new("private-blob-data", "tool://archive.bin"),
                ),
            )),
            acp_v2::ContentBlock::Image(acp_v2::ImageContent::new("not-base64", "image/png")),
            acp_v2::ContentBlock::Audio(acp_v2::AudioContent::new(
                "private-audio-data",
                "audio/wav",
            )),
            "after".into(),
        ] {
            content.append(chunk, &language_registry, PathStyle::local(), cx);
        }
        assert!(matches!(
            content
                .blocks()
                .map(|block| block.render)
                .collect::<Vec<_>>()
                .as_slice(),
            [
                RenderBlock::Markdown { .. },
                RenderBlock::EmbeddedResource { .. },
                RenderBlock::Markdown { .. },
                RenderBlock::EmbeddedResource { markdown: None, .. },
                RenderBlock::Unsupported { .. },
                RenderBlock::Unsupported { .. },
                RenderBlock::Markdown { .. },
            ]
        ));
        assert_eq!(
            content.to_markdown(cx),
            concat!(
                "before\n\n```\nresource text\n```\n\n",
                "[@https://example.com/resource](https://example.com/resource)\n\n",
                "tool://archive.bin\n\n",
                "Image content could not be displayed.\n\n",
                "Audio content is not supported.\n\nafter",
            )
        );
        assert_eq!(
            content
                .markdowns()
                .map(|markdown| markdown.read(cx).source())
                .collect::<Vec<_>>(),
            [
                "before",
                "```\nresource text\n```",
                "[@https://example.com/resource](https://example.com/resource)",
                "Image content could not be displayed.",
                "Audio content is not supported.",
                "after",
            ]
        );
        assert!(!content.to_markdown(cx).contains("private-audio-data"));
        assert!(!content.to_markdown(cx).contains("private-blob-data"));
        for (render_index, source_index) in [(1, 1), (3, 3)] {
            let source = &content.source_blocks[source_index];
            let rendered_block = content.blocks().nth(render_index).expect("rendered block");
            assert!(matches!(
                rendered_block.render,
                RenderBlock::EmbeddedResource { .. }
            ));
            assert!(std::ptr::eq(
                source,
                rendered_block.source.expect("source block")
            ));
        }
    });
}

#[gpui::test]
fn test_v2_other_content_preserves_raw_source_and_renders_fallback(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let raw_fields = AcpIndexMap::from([
            (
                "payload".to_string(),
                json!({"nested": [1, {"value": "original"}]}),
            ),
            ("_meta".to_string(), json!({"source": "future-agent"})),
        ]);
        let source = acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_custom_payload",
            raw_fields.clone(),
        ));

        let content =
            MessageContent::new(source.clone(), &language_registry, PathStyle::local(), cx);
        let rendered_blocks = content.blocks().collect::<Vec<_>>();
        let [rendered] = rendered_blocks.as_slice() else {
            panic!("expected one fallback block");
        };
        assert_eq!(content.source_blocks(), std::slice::from_ref(&source));
        assert!(std::ptr::eq(
            rendered.source.expect("fallback source"),
            &content.source_blocks()[0],
        ));
        assert_eq!(rendered.unsupported_content(), Some(&source));
        assert_eq!(
            rendered.to_markdown(cx),
            "Unknown content type is not supported."
        );

        let output = ContentBlock::new_output(source, &language_registry, cx);
        let Some(acp_v2::ContentBlock::Other(other)) = output.unsupported_content() else {
            panic!("expected original unknown source");
        };
        assert_eq!(other.type_, "_custom_payload");
        assert_eq!(other.fields, raw_fields);
        assert_eq!(
            output.to_markdown(cx),
            "Unknown content type is not supported."
        );
    });
}

#[gpui::test]
async fn test_threads_release_image_claims(cx: &mut TestAppContext) {
    init_test(cx);
    let first = new_test_thread(cx).await;
    let second = new_test_thread(cx).await;
    let cx = cx.add_empty_window();
    let set_message = |thread: &Entity<AcpThread>,
                       content: Option<Vec<acp_v2::ContentBlock>>,
                       cx: &mut VisualTestContext| {
        thread.update(cx, |thread, cx| {
            let message = acp_v2::AgentMessage::new("answer").content(content);
            thread.upsert_assistant_message(message, cx).unwrap();
            only_keyed_message(thread).1.images().next().cloned()
        })
    };
    let image = set_message(&first, Some(vec![message_test_image()]), cx).expect("image");
    let is_cached = |cx: &mut VisualTestContext| cx.read(|cx| image.is_asset_cached(cx));
    cx.update(|window, cx| image.clone().get_render_image(window, cx));

    set_message(&second, Some(vec!["text".into()]), cx);
    set_message(&second, Some(vec![message_test_image()]), cx);
    first.update(cx, |thread, cx| thread.truncate_entries(0, cx));
    assert!(is_cached(cx), "the second thread still has the image");

    set_message(&second, None, cx);
    drop(second);
    cx.update(|_, _| {});
    assert!(!is_cached(cx), "released with the second thread");

    set_message(&first, Some(vec![message_test_image()]), cx);
    cx.update(|window, cx| image.clone().get_render_image(window, cx));
    first.update(cx, |thread, cx| thread.truncate_entries(0, cx));
    assert!(!is_cached(cx), "truncation releases the image");
}

#[gpui::test]
async fn test_claims_images_of_entries_pushed_in_one_update(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let cx = cx.add_empty_window();
    let image = thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, message_test_image(), cx);
        thread.push_assistant_content_block("reply".into(), false, cx);
        thread.entries[0].images()[0].clone()
    });
    cx.update(|window, cx| image.clone().get_render_image(window, cx));
    thread.update(cx, |thread, cx| thread.truncate_entries(1, cx));
    assert!(cx.read(|cx| image.is_asset_cached(cx)));

    drop(thread);
    cx.update(|_, _| {});
    assert!(!cx.read(|cx| image.is_asset_cached(cx)));
}
