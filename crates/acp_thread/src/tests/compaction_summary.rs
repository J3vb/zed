use super::*;

#[gpui::test]
async fn test_context_compaction_session_updates(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("failed to create ACP thread");

    thread.update(cx, |thread, cx| {
        for text in ["first ", "second"] {
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionSummaryChunk(
                        acp_v1::CompactionSummaryChunk::new(
                            "compaction",
                            acp_v1::ContentBlock::Text(acp_v1::TextContent::new(text)),
                        )
                        .meta(acp_v1::Meta::from_iter([("delivery".into(), true.into())])),
                    ),
                    cx,
                )
                .expect("summary chunks can precede the first status update");
        }
        let [AgentThreadEntry::ContextCompaction(compaction)] = thread.entries.as_slice() else {
            panic!("chunk-first compaction must create one timeline entry");
        };
        assert_eq!(compaction.status, ContextCompactionStatus::InProgress);
        assert!(compaction.meta.is_none());
        assert!(thread.to_markdown(cx).contains("first second"));

        for summary in ["retained context", "replacement summary"] {
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionUpdate(
                        acp_v1::CompactionUpdate::new(
                            "compaction",
                            acp_v1::CompactionStatus::Completed,
                        )
                        .summary(vec![acp_v1::ContentBlock::Text(
                            acp_v1::TextContent::new(summary),
                        )]),
                    ),
                    cx,
                )
                .expect("failed to set context compaction summary");
            let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.last()
            else {
                panic!("compaction entry must exist");
            };
            assert_eq!(compaction.status, ContextCompactionStatus::Completed);
            assert!(compaction.error.is_none());
            assert_eq!(
                compaction
                    .summary
                    .blocks()
                    .next()
                    .map(|block| block.to_markdown(cx)),
                Some(summary)
            );
            assert_eq!(
                thread.to_markdown(cx),
                format!("## Context Compaction (Completed)\n\n{summary}\n\n")
            );
            let entry = thread.entries.last().expect("compaction entry must exist");
            assert!(!entry.has_pending_markdown_render(cx));
            for markdown in compaction.summary.markdowns() {
                markdown.update(cx, |markdown, cx| markdown.ensure_parsed(cx));
            }
            assert!(entry.has_pending_markdown_render(cx));
        }

        thread
            .handle_session_update(
                acp_v1::SessionUpdate::CompactionUpdate(
                    acp_v1::CompactionUpdate::new("compaction", acp_v1::CompactionStatus::Failed)
                        .summary(None::<Vec<acp_v1::ContentBlock>>)
                        .error("model unavailable"),
                ),
                cx,
            )
            .expect("failed to record context compaction failure");
        let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.last() else {
            panic!("compaction entry must still exist");
        };
        assert_eq!(compaction.status, ContextCompactionStatus::Failed);
        assert_eq!(compaction.summary.blocks().len(), 0);
        assert_eq!(
            compaction
                .error
                .as_ref()
                .map(|error| error.read(cx).source().as_ref()),
            Some("model unavailable")
        );
        assert_eq!(
            thread.to_markdown(cx),
            "## Context Compaction (Failed)\n\n**Error:** model unavailable\n\n"
        );
        assert!(
            thread
                .entries
                .last()
                .expect("compaction entry must exist")
                .has_pending_markdown_render(cx)
        );

        for error in [
            MaybeUndefined::Undefined,
            MaybeUndefined::Value("model *still* unavailable".to_string()),
            MaybeUndefined::Null,
        ] {
            let expected_error = match &error {
                MaybeUndefined::Undefined => Some("model unavailable".to_string()),
                MaybeUndefined::Value(error) => Some(error.clone()),
                MaybeUndefined::Null => None,
            };
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionUpdate(
                        acp_v1::CompactionUpdate::new(
                            "compaction",
                            acp_v1::CompactionStatus::Failed,
                        )
                        .error(error),
                    ),
                    cx,
                )
                .expect("failed to patch compaction error");
            let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.last()
            else {
                panic!("compaction entry must still exist");
            };
            assert_eq!(
                compaction
                    .error
                    .as_ref()
                    .map(|error| error.read(cx).source().to_string()),
                expected_error
            );
            if let Some(error) = expected_error {
                assert!(
                    thread
                        .to_markdown(cx)
                        .contains(&format!("**Error:** {}", MarkdownEscaped(&error)))
                );
            }
        }

        for summary in [
            vec![acp_v1::ContentBlock::Text(acp_v1::TextContent::new(""))],
            Vec::new(),
        ] {
            let expected_length = summary.len();
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionUpdate(
                        acp_v1::CompactionUpdate::new(
                            "compaction",
                            acp_v1::CompactionStatus::Completed,
                        )
                        .summary(summary),
                    ),
                    cx,
                )
                .expect("failed to patch compaction summary");
            let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.last()
            else {
                panic!("compaction entry must still exist");
            };
            assert_eq!(compaction.summary.blocks().len(), expected_length);
        }
    });
}

#[gpui::test]
async fn test_context_compaction_preserves_summary_content(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("failed to create ACP thread");
    let image_data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";
    let text_resource =
        acp_v1::EmbeddedResource::new(acp_v1::EmbeddedResourceResource::TextResourceContents(
            acp_v1::TextResourceContents::new("Retained resource text", "summary://context")
                .mime_type("text/markdown".to_string()),
        ));
    let blob_resource =
        acp_v1::EmbeddedResource::new(acp_v1::EmbeddedResourceResource::BlobResourceContents(
            acp_v1::BlobResourceContents::new("c3VtbWFyeQ==", "summary://attachment")
                .mime_type("application/octet-stream".to_string()),
        ));
    let audio = acp_v1::ContentBlock::Audio(acp_v1::AudioContent::new("YXVkaW8=", "audio/wav"));
    let blocks = vec![
        acp_v1::ContentBlock::Text(acp_v1::TextContent::new("retained ").meta(
            acp_v1::Meta::from_iter([(
                "text".into(),
                serde_json::json!({"part": 1, "nested": [null, true]}),
            )]),
        )),
        acp_v1::ContentBlock::Text(acp_v1::TextContent::new("context").meta(
            acp_v1::Meta::from_iter([("text".into(), serde_json::json!({"part": 2}))]),
        )),
        acp_v1::ContentBlock::Resource(text_resource),
        acp_v1::ContentBlock::Image(acp_v1::ImageContent::new(image_data, "image/png").meta(
            acp_v1::Meta::from_iter([(
                "image".into(),
                serde_json::json!({"nested": [1, {"value": "retained"}]}),
            )]),
        )),
        acp_v1::ContentBlock::ResourceLink(acp_v1::ResourceLink::new(
            "Reference",
            "https://example.com/context",
        )),
        audio.clone(),
        acp_v1::ContentBlock::Resource(blob_resource),
    ];
    let source_blocks = blocks
        .iter()
        .cloned()
        .map(content::from_v1)
        .collect::<Result<Vec<_>>>()
        .expect("convert retained content");
    let [
        _,
        _,
        acp_v2::ContentBlock::Resource(text_resource),
        _,
        _,
        stored_audio,
        acp_v2::ContentBlock::Resource(blob_resource),
    ] = source_blocks.as_slice()
    else {
        panic!("expected retained summary content");
    };

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::CompactionUpdate(acp_v1::CompactionUpdate::new(
                    "compaction",
                    acp_v1::CompactionStatus::InProgress,
                )),
                cx,
            )
            .expect("failed to start compaction");
        for block in &blocks {
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionSummaryChunk(
                        acp_v1::CompactionSummaryChunk::new("compaction", block.clone()),
                    ),
                    cx,
                )
                .expect("failed to append summary block");
        }
    });

    for replace_summary in [false, true] {
        thread.update(cx, |thread, cx| {
            let mut update =
                acp_v1::CompactionUpdate::new("compaction", acp_v1::CompactionStatus::Completed);
            if replace_summary {
                update = update.summary(blocks.clone());
            }
            thread
                .handle_session_update(acp_v1::SessionUpdate::CompactionUpdate(update), cx)
                .expect("failed to complete compaction");
        });
        thread.read_with(cx, |thread, cx| {
            let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.first()
            else {
                panic!("expected compaction entry");
            };
            assert_eq!(compaction.summary.source_blocks(), source_blocks);
            let rendered = compaction.summary.blocks().collect::<Vec<_>>();
            let [text, resource, image, link, unsupported, blob] = rendered.as_slice() else {
                panic!("expected six retained content blocks");
            };
            assert_eq!(text.to_markdown(cx), "retained context");
            assert_eq!(
                resource.embedded_resource().map(|(resource, _)| resource),
                Some(text_resource)
            );
            assert_eq!(resource.to_markdown(cx), "Retained resource text");
            assert_eq!(
                image
                    .image()
                    .and_then(|(_, dimensions)| dimensions)
                    .map(|size| (size.width, size.height)),
                Some((1, 1))
            );
            assert_eq!(
                link.resource_link().map(|link| link.uri.as_str()),
                Some("https://example.com/context")
            );
            let Some(content) = unsupported.unsupported_content() else {
                panic!("expected preserved audio with a visible fallback");
            };
            assert_eq!(content, stored_audio);
            assert!(unsupported.visible_content(cx));
            assert_eq!(
                blob.embedded_resource().map(|(resource, _)| resource),
                Some(blob_resource)
            );
            assert!(blob.visible_content(cx));
            assert_eq!(
                thread.to_markdown(cx),
                concat!(
                    "## Context Compaction (Completed)\n\n",
                    "retained context\n\n",
                    "Retained resource text\n\n",
                    "`Image`\n\n",
                    "https://example.com/context\n\n",
                    "Audio content is not supported.\n\n",
                    "summary://attachment\n\n",
                )
            );
        });
    }

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::CompactionUpdate(
                    acp_v1::CompactionUpdate::new(
                        "compaction",
                        acp_v1::CompactionStatus::Completed,
                    )
                    .summary(vec![audio.clone()]),
                ),
                cx,
            )
            .expect("failed to replace summary with audio");
    });
    thread.read_with(cx, |thread, cx| {
        let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.first() else {
            panic!("expected compaction entry");
        };
        assert_eq!(
            compaction.summary.source_blocks(),
            std::slice::from_ref(stored_audio)
        );
        let rendered = compaction.summary.blocks().collect::<Vec<_>>();
        assert!(matches!(
            rendered.as_slice(),
            [block] if block.unsupported_content() == Some(stored_audio)
        ));
        assert!(
            thread
                .to_markdown(cx)
                .contains("Audio content is not supported.")
        );
    });
}
