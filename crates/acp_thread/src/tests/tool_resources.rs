use super::*;

#[gpui::test]
fn test_tool_content_retains_and_refreshes_inner_and_envelope_meta(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let make_content = |inner: &str, outer: &str| {
            acp_v2::ToolCallContent::Content(Box::new(
                acp_v2::Content::new(acp_v2::ContentBlock::Text(
                    acp_v2::TextContent::new("same")
                        .meta(acp_v2::Meta::from_iter([("inner".into(), inner.into())])),
                ))
                .meta(acp_v2::Meta::from_iter([("outer".into(), outer.into())])),
            ))
        };
        let prepared = PreparedToolCallContent::prepare_v2(
            vec![make_content("first", "first")],
            ToolCallOrigin::AcpV2,
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("prepare content");
        let mut content = ToolCallContent::from_prepared(
            prepared.into_iter().next().expect("content"),
            &languages,
            cx,
        );
        let original = content.markdown().expect("markdown").clone();
        let prepared = PreparedToolCallContent::prepare_v2(
            vec![make_content("second", "second")],
            ToolCallOrigin::AcpV2,
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("prepare update");
        content.update_from_prepared(prepared.into_iter().next().expect("update"), &languages, cx);
        let ToolCallContent::Text {
            markdown,
            fragments,
        } = &content
        else {
            panic!("text block");
        };
        let [fragment] = fragments.as_slice() else {
            panic!("expected one fragment")
        };
        assert_eq!(markdown, &original);
        assert_eq!(
            fragment.meta.as_ref().and_then(|meta| meta.get("outer")),
            Some(&serde_json::json!("second"))
        );
        assert_eq!(
            fragment
                .content
                .meta
                .as_ref()
                .and_then(|meta| meta.get("inner")),
            Some(&serde_json::json!("second"))
        );
    });
}

#[gpui::test]
fn test_tool_content_resource_updates_refresh_source_and_reuse_rendering(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let resource = |uri: &str, mime: &str| {
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::TextResourceContents(
                    acp_v2::TextResourceContents::new("**text**", uri)
                        .mime_type(mime)
                        .meta(acp_v2::Meta::from_iter([("uri".into(), json!(uri))])),
                ),
            ))
        };
        let mut content = ToolCallContent::from_prepared(
            PreparedToolCallContent::ContentBlock(acp_v2::Content::new(resource(
                "tool://old",
                "text/markdown",
            ))),
            &languages,
            cx,
        );
        let markdown = content.markdown().expect("preview").clone();
        for mime in ["text/markdown", "text/plain"] {
            let source = resource("tool://new", mime);
            content.update_from_prepared(
                PreparedToolCallContent::ContentBlock(acp_v2::Content::new(source.clone())),
                &languages,
                cx,
            );
            assert_eq!(content.markdown(), Some(&markdown));
            let ToolCallContent::ContentBlock { block, .. } = &content else {
                panic!("resource");
            };
            assert_eq!(block.source.as_ref(), Some(&source));
            assert_eq!(
                markdown.read(cx).source().as_ref(),
                if mime == "text/markdown" {
                    "**text**"
                } else {
                    "```\n**text**\n```"
                },
            );
        }

        let acp_v2::ContentBlock::Image(image) = message_test_image() else {
            panic!("image fixture");
        };
        let blob = |uri: &str| {
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::BlobResourceContents(
                    acp_v2::BlobResourceContents::new(image.data.clone(), uri)
                        .mime_type(image.mime_type.clone()),
                ),
            ))
        };
        content.update_from_prepared(
            PreparedToolCallContent::ContentBlock(acp_v2::Content::new(blob("tool://old.png"))),
            &languages,
            cx,
        );
        assert!(content.markdown().is_none());
        let decoded = content.image().expect("embedded image").0.clone();
        let source = blob("tool://renamed.png");
        content.update_from_prepared(
            PreparedToolCallContent::ContentBlock(acp_v2::Content::new(source.clone())),
            &languages,
            cx,
        );
        assert!(Arc::ptr_eq(content.image().expect("image").0, &decoded));
        let ToolCallContent::ContentBlock { block, .. } = &content else {
            panic!("resource image");
        };
        assert_eq!(block.source.as_ref(), Some(&source));
    });
}

#[gpui::test]
fn test_tool_content_image_metadata_update_reuses_decoded_image(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let acp_v2::ContentBlock::Image(image) = message_test_image() else {
            panic!("image");
        };
        let mut content = ToolCallContent::from_prepared(
            PreparedToolCallContent::ContentBlock(acp_v2::Content::new(
                acp_v2::ContentBlock::Image(image.clone()),
            )),
            &languages,
            cx,
        );
        let original = content.image().expect("image").0.clone();
        content.update_from_prepared(
            PreparedToolCallContent::ContentBlock(acp_v2::Content::new(
                acp_v2::ContentBlock::Image(
                    image.meta(acp_v2::Meta::from_iter([("revision".into(), 2.into())])),
                ),
            )),
            &languages,
            cx,
        );
        assert!(Arc::ptr_eq(&original, content.image().expect("image").0));
        let ToolCallContent::ContentBlock { block, .. } = &content else {
            panic!("image block");
        };
        let Some(acp_v2::ContentBlock::Image(source)) = block.source.as_ref() else {
            panic!("retained image");
        };
        assert_eq!(
            source.meta.as_ref().and_then(|meta| meta.get("revision")),
            Some(&serde_json::json!(2))
        );
    });
}

#[gpui::test]
fn test_tool_content_session_references_are_kept_from_v1_and_v2(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        let languages = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let meta = acp_v2::Meta::from_iter([("revision".into(), 1.into())]);
        let mut prepared = PreparedToolCallContent::prepare(
            vec![acp_v1::ToolCallContent::Session(
                acp_v1::SessionReference::new("from-v1").meta(meta.clone()),
            )],
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("prepare v1 content");
        prepared.extend(
            PreparedToolCallContent::prepare_v2(
                vec![acp_v2::ToolCallContent::Session(
                    acp_v2::SessionReference::new("from-v2"),
                )],
                ToolCallOrigin::AcpV2,
                ToolTerminalResolver::registered(&HashMap::default()),
                cx,
            )
            .expect("prepare v2 content"),
        );
        let content: Vec<_> = prepared
            .into_iter()
            .map(|content| ToolCallContent::from_prepared(content, &languages, cx))
            .collect();
        let [
            ToolCallContent::SessionReference(from_v1),
            ToolCallContent::SessionReference(from_v2),
        ] = content.as_slice()
        else {
            panic!("expected two session references, got {content:?}");
        };
        assert_eq!(
            from_v1,
            &acp_v2::SessionReference::new("from-v1").meta(meta)
        );
        assert_eq!(from_v2, &acp_v2::SessionReference::new("from-v2"));
    });
}

#[gpui::test]
async fn test_tool_call_content_preserves_embedded_text_resource(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let content = acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::TextResourceContents(
                acp_v2::TextResourceContents::new("echo 'hello from exec test'", "tool://preview")
                    .mime_type("text/x-shellscript".to_string()),
            ),
        ));

        let block = ContentBlock::new_output(content, &language_registry, cx);

        let Some((resource, markdown)) = block.as_view().embedded_resource() else {
            panic!("expected embedded resource block, got {block:?}");
        };
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(text) => {
                assert_eq!(text.text, "echo 'hello from exec test'");
                assert_eq!(text.uri, "tool://preview");
                assert_eq!(
                    text.mime_type.as_ref().map(AsRef::as_ref),
                    Some("text/x-shellscript")
                );
            }
            other => panic!("expected text resource contents, got {other:?}"),
        }

        let markdown = markdown
            .as_ref()
            .expect("text resources should have renderable markdown")
            .read(cx)
            .source()
            .to_string();
        assert_eq!(markdown, "```sh\necho 'hello from exec test'\n```");
        assert_eq!(
            block.to_markdown(cx),
            "```sh\necho 'hello from exec test'\n```"
        );
        assert_eq!(block.text_content(cx), Some("echo 'hello from exec test'"));

        let untyped = ContentBlock::new_output(
            acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::TextResourceContents(
                    acp_v2::TextResourceContents::new("# plain preview", "tool://preview"),
                ),
            )),
            &language_registry,
            cx,
        );
        assert_eq!(untyped.to_markdown(cx), "```\n# plain preview\n```");
        assert_eq!(untyped.text_content(cx), Some("# plain preview"));
    });
}

#[gpui::test]
async fn test_tool_call_content_renders_embedded_image_blob_resource(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);

    cx.update(|cx| {
            let language_registry =
                Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
            let image_blob = acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
                acp_v2::EmbeddedResourceResource::BlobResourceContents(
                    acp_v2::BlobResourceContents::new(
                        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
                        "tool://preview.png",
                    )
                    .mime_type("image/png".to_string()),
                ),
            ));

            let block = ContentBlock::new_output(
                image_blob,
                &language_registry,
                cx,
            );

            let Some((image, dimensions)) = block.image() else {
                panic!("expected image block, got {block:?}");
            };
            assert_eq!(image.format(), gpui::ImageFormat::PNG);
            assert_eq!(
                dimensions.map(|size| (size.width, size.height)),
                Some((1, 1))
            );
            assert_eq!(block.to_markdown(cx), "`Image`");
            assert_eq!(block.text_content(cx), None);
        });
}

#[gpui::test]
async fn test_tool_call_content_falls_back_for_non_image_blob_resource(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);

    cx.update(|cx| {
        let language_registry = Arc::new(LanguageRegistry::test(cx.background_executor().clone()));
        let archive_blob = acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::BlobResourceContents(
                acp_v2::BlobResourceContents::new("not an image", "tool://archive.bin")
                    .mime_type("application/octet-stream".to_string()),
            ),
        ));

        let block = ContentBlock::new_output(archive_blob, &language_registry, cx);

        let Some((resource, markdown)) = block.as_view().embedded_resource() else {
            panic!("expected embedded resource block, got {block:?}");
        };
        assert!(markdown.is_none());
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => {
                assert_eq!(blob.uri, "tool://archive.bin");
                assert_eq!(
                    blob.mime_type.as_ref().map(AsRef::as_ref),
                    Some("application/octet-stream")
                );
            }
            other => panic!("expected blob resource contents, got {other:?}"),
        }
        assert_eq!(block.to_markdown(cx), "tool://archive.bin");
        assert_eq!(block.text_content(cx), None);

        let invalid_image_blob = acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::BlobResourceContents(
                acp_v2::BlobResourceContents::new("not-base64", "tool://preview.png")
                    .mime_type("image/png".to_string()),
            ),
        ));
        let invalid = ContentBlock::new_output(invalid_image_blob, &language_registry, cx);
        let Some((resource, markdown)) = invalid.as_view().embedded_resource() else {
            panic!("expected embedded resource block, got {invalid:?}");
        };
        assert!(markdown.is_none());
        assert_eq!(
            ContentBlock::embedded_resource_label(resource),
            "tool://preview.png"
        );
        assert_eq!(invalid.to_markdown(cx), "tool://preview.png");
    });
}
