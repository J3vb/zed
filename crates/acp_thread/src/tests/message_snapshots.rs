use super::*;

#[gpui::test]
fn test_message_content_retains_source_before_rendering(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let annotations = acp_v2::Annotations::new().priority(0.5);
        let blocks = vec![
            acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("")
                    .annotations(annotations.clone())
                    .meta(acp_v1::Meta::from_iter([("empty".into(), json!(true))])),
            ),
            acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("hello ")
                    .meta(acp_v1::Meta::from_iter([("part".into(), json!(1))])),
            ),
            acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("world")
                    .meta(acp_v1::Meta::from_iter([("part".into(), json!(2))])),
            ),
            match message_test_image() {
                acp_v2::ContentBlock::Image(image) => acp_v2::ContentBlock::Image(
                    image
                        .uri("file:///original.png".to_string())
                        .annotations(annotations)
                        .meta(acp_v1::Meta::from_iter([("image".into(), json!(42))])),
                ),
                _ => unreachable!("fixture is an image"),
            },
            acp_v2::ContentBlock::ResourceLink(
                acp_v2::ResourceLink::new("original name", "https://example.com/file")
                    .description("original description".to_string())
                    .title("original title".to_string())
                    .meta(acp_v1::Meta::from_iter([(
                        "link".into(),
                        json!("original"),
                    )])),
            ),
        ];
        let mut content = MessageContent::default();
        for block in &blocks {
            content.append(block.clone(), &languages, PathStyle::local(), cx);
        }
        assert_eq!(content.source_blocks(), blocks);
        let render_blocks = content.blocks().collect::<Vec<_>>();
        let [first, image, last] = render_blocks.as_slice() else {
            panic!("text coalesces, link renders as a mention, image stays an image");
        };
        assert!(image.image().is_some());
        assert!(last.markdown().is_some());
        assert_eq!(
            first.markdown().expect("text").read(cx).source(),
            "hello world"
        );
        assert_eq!(
            content.to_markdown(cx),
            "hello world\n\n`Image`\n\n[@https://example.com/file](https://example.com/file)"
        );
    });
}

#[gpui::test]
fn test_message_content_replaces_mixed_blocks_in_place(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let path_style = PathStyle::local();
        let image = message_test_image();
        let initial = vec!["before".into(), image.clone(), "after".into()];
        let mut content = MessageContent::default();
        for block in &initial {
            content.append(block.clone(), &languages, path_style, cx);
        }
        let original = content.blocks().collect::<Vec<_>>();
        let before = original[0].markdown().expect("first text").clone();
        let decoded_image = original[1].image().expect("image").0.clone();
        let after = original[2].markdown().expect("last text").clone();

        content.replace(initial.clone(), &languages, path_style, cx);
        assert_eq!(content.source_blocks(), initial);
        assert_eq!(
            content.blocks().nth(0).and_then(|block| block.markdown()),
            Some(&before)
        );
        assert!(Arc::ptr_eq(
            content
                .blocks()
                .nth(1)
                .and_then(|block| block.image())
                .expect("image")
                .0,
            &decoded_image
        ));
        assert_eq!(
            content.blocks().nth(2).and_then(|block| block.markdown()),
            Some(&after)
        );

        let modified_image = match image {
            acp_v2::ContentBlock::Image(image) => acp_v2::ContentBlock::Image(
                image
                    .uri("file:///renamed.png".to_string())
                    .meta(acp_v1::Meta::from_iter([("updated".into(), json!(true))])),
            ),
            _ => panic!("image fixture"),
        };
        let replacement = vec![
            acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("new ")
                    .meta(acp_v1::Meta::from_iter([("part".into(), json!(1))])),
            ),
            "text".into(),
            modified_image,
            "changed".into(),
        ];
        content.replace(replacement.clone(), &languages, path_style, cx);
        assert_eq!(content.source_blocks(), replacement);
        assert_eq!(content.to_markdown(cx), "new text\n\n`Image`\n\nchanged");
        assert_eq!(before.read(cx).source(), "new text");
        assert_eq!(after.read(cx).source(), "changed");
        assert_eq!(
            content.blocks().nth(0).and_then(|block| block.markdown()),
            Some(&before)
        );
        assert_eq!(
            content.blocks().nth(2).and_then(|block| block.markdown()),
            Some(&after)
        );
        assert!(Arc::ptr_eq(
            content
                .blocks()
                .nth(1)
                .and_then(|block| block.image())
                .expect("image")
                .0,
            &decoded_image
        ));

        content.replace(Vec::new(), &languages, path_style, cx);
        assert!(content.source_blocks().is_empty());
        assert_eq!(content.blocks().len(), 0);
        content.append("again".into(), &languages, path_style, cx);
        assert_eq!(content.to_markdown(cx), "again");
    });
}

#[gpui::test]
fn test_message_content_snapshot_overrides_deferred_source(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let mut content = MessageContent::new("visible".into(), &languages, PathStyle::local(), cx);
        let markdown = content.markdowns().next().expect("markdown").clone();
        content.append_deferred_text(acp_v2::TextContent::new("hidden"));
        assert_eq!(markdown.read(cx).source(), "visible");
        content.replace(vec!["snapshot".into()], &languages, PathStyle::local(), cx);
        assert_eq!(content.source_blocks(), &["snapshot".into()]);
        assert_eq!(content.to_markdown(cx), "snapshot");
        assert_eq!(content.markdowns().next(), Some(&markdown));
    });
}

#[gpui::test]
fn test_message_content_source_versions_track_source_not_rendering(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let path_style = PathStyle::local();
        let mut content = MessageContent::default();
        let other_content = MessageContent::default();
        assert_eq!(content, other_content);
        assert_ne!(content.source_version(), other_content.source_version());

        let empty_version = content.source_version();
        content.append("first".into(), &languages, path_style, cx);
        assert_ne!(content.source_version(), empty_version);
        let appended_version = content.source_version();
        content.append_deferred_text(acp_v2::TextContent::new(" hidden"));
        assert_ne!(content.source_version(), appended_version);
        let deferred_version = content.source_version();
        let snapshot = content.source_blocks().to_vec();
        content.replace(snapshot, &languages, path_style, cx);
        assert_eq!(content.to_markdown(cx), "first hidden");
        assert_eq!(content.source_version(), deferred_version);
        content.shrink_source_capacity();
        assert_eq!(content.source_version(), deferred_version);

        content.replace_prompt(Vec::new(), &languages, path_style, cx);
        assert_ne!(content.source_version(), deferred_version);
        let cleared_version = content.source_version();
        content.append_prompt("".into(), &languages, path_style, cx);
        assert_ne!(content.source_version(), cleared_version);
        assert_eq!(content.source_blocks(), &["".into()]);
    });
}

#[gpui::test]
fn test_message_content_snapshot_keeps_image_fallback_until_payload_changes(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let image = acp_v2::ImageContent::new("invalid-base64", "image/png");
        let mut content = MessageContent::new(
            acp_v2::ContentBlock::Image(image.clone()),
            &languages,
            PathStyle::local(),
            cx,
        );
        let fallback = content.markdowns().next().expect("image fallback").clone();
        let updated = acp_v2::ContentBlock::Image(image.meta(acp_v2::Meta::from_iter([(
            "caption".into(),
            json!("updated"),
        )])));
        content.replace(vec![updated.clone()], &languages, PathStyle::local(), cx);
        assert_eq!(content.source_blocks(), &[updated]);
        assert_eq!(content.markdowns().next(), Some(&fallback));
        assert_eq!(
            content.to_markdown(cx),
            "Image content could not be displayed."
        );

        content.replace(
            vec![message_test_image()],
            &languages,
            PathStyle::local(),
            cx,
        );
        assert!(content.blocks().next().expect("image").image().is_some());
        assert_eq!(content.markdowns().count(), 0);
    });
}

#[gpui::test]
fn test_message_content_snapshot_preserves_unknown_source(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let unknown = acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future",
            AcpIndexMap::from([
                ("payload".to_string(), json!({"nested": [1, 2]})),
                ("_meta".to_string(), json!({"source": "agent"})),
            ]),
        ));
        let blocks = vec![
            acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new("before")
                    .annotations(acp_v2::Annotations::new().priority(0.5)),
            ),
            unknown.clone(),
            "after".into(),
        ];
        let mut content = MessageContent::default();
        content.replace(blocks.clone(), &languages, PathStyle::local(), cx);
        assert_eq!(content.source_blocks(), blocks);
        assert_eq!(content.blocks().len(), 3);
        let fallback = content.blocks().nth(1).expect("unknown block");
        assert_eq!(fallback.unsupported_content(), Some(&unknown));
        assert!(std::ptr::eq(
            fallback.source.expect("source"),
            &content.source_blocks()[1]
        ));
        assert_eq!(
            content.to_markdown(cx),
            "before\n\nUnknown content type is not supported.\n\nafter"
        );
    });
}
