use super::*;

#[gpui::test]
async fn test_adjacent_tool_text_renders_together_across_snapshots_and_chunks(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let chunk =
            |content: acp_v2::ContentBlock| acp_v2::ToolCallContentChunk::new("tool", content);
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("tool")
                    .content(vec!["**First".into(), " item**: ".into()]),
                cx,
            )
            .expect("snapshot");
        for chunk in [
            chunk("Str".into()),
            chunk("eam".into()),
            chunk(acp_v2::ContentBlock::ResourceLink(
                acp_v2::ResourceLink::new("notes", "file:///notes.md"),
            )),
            chunk(" after link".into()),
            chunk(acp_v2::ContentBlock::Text(
                acp_v2::TextContent::new(" annotated")
                    .annotations(acp_v2::Annotations::new().priority(0.5)),
            )),
            chunk(" plain".into()),
            acp_v2::ToolCallContentChunk::new(
                "tool",
                acp_v2::ToolCallContent::Content(Box::new(
                    acp_v2::Content::new(" with meta")
                        .meta(acp_v2::Meta::from_iter([("item".into(), json!(true))])),
                )),
            ),
        ] {
            thread
                .append_tool_call_content_chunk(chunk, cx)
                .expect("tool chunk");
        }
        let (_, call) = thread.tool_call(&"tool".into()).expect("tool");
        let [
            before_link,
            ToolCallContent::ContentBlock { block, .. },
            ToolCallContent::Text {
                fragments,
                markdown,
            },
        ] = call.content()
        else {
            panic!("a resource link separates two text runs");
        };
        assert_eq!(before_link.to_markdown(cx), "**First item**: Stream");
        assert!(block.as_view().resource_link().is_some());
        assert_eq!(
            markdown.read(cx).source(),
            " after link annotated plain with meta"
        );
        let [_, annotated, _, with_meta] = fragments.as_slice() else {
            panic!("four source fragments")
        };
        assert!(annotated.content.annotations.is_some());
        assert_eq!(
            with_meta.meta.as_ref().and_then(|meta| meta.get("item")),
            Some(&json!(true))
        );
    });
}

#[gpui::test]
async fn test_tool_content_chunk_ordering_and_targeting(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let events = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let events = events.clone();
        cx.subscribe(&thread, move |_, event, _| match event {
            AcpThreadEvent::NewEntry => events.borrow_mut().push(None),
            AcpThreadEvent::EntryUpdated(index) => events.borrow_mut().push(Some(*index)),
            _ => {}
        })
    });
    thread.update(cx, |thread, cx| {
        let first_id = acp_v2::ToolCallId::new("first");
        let second_id = acp_v2::ToolCallId::new("first-extra");
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("first", "original")
                    .meta(meta_with_tool_name("delivery_only")),
                cx,
            )
            .expect("chunk creates a minimal tool");
        let (_, first) = thread.tool_call(&first_id).expect("first tool");
        assert_eq!(first.reported_kind, None);
        assert_eq!(first.reported_status, None);
        assert_eq!(first.meta, None);
        let original = first.content()[0]
            .markdown()
            .expect("original text")
            .clone();
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("first-extra", "second"),
                cx,
            )
            .expect("chunk for distinct ID");
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("first", "historical"),
                cx,
            )
            .expect("append to the older tool");
        let (index, first) = thread.tool_call(&first_id).expect("historical tool");
        assert_eq!(index, 0);
        assert_eq!(first.content()[0].markdown(), Some(&original));
        // Adjacent text chunks continue the same text block.
        assert_eq!(original.read(cx).source(), "originalhistorical");
        assert_eq!(
            first
                .content()
                .iter()
                .map(|item| item.to_markdown(cx))
                .collect::<Vec<_>>(),
            ["originalhistorical"]
        );
        let (index, second) = thread.tool_call(&second_id).expect("second tool");
        assert_eq!(index, 1);
        assert_eq!(second.content().len(), 1);
        assert_eq!(second.content()[0].to_markdown(cx), "second");
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("first")
                    .content(vec!["replacement".into()])
                    .raw_output(json!("raw fallback")),
                cx,
            )
            .expect("snapshot replaces chunks");
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("first", "after replacement"),
                cx,
            )
            .expect("append after replacement");
        assert_eq!(
            thread
                .tool_call(&first_id)
                .expect("tool")
                .1
                .content()
                .iter()
                .map(|item| item.to_markdown(cx))
                .collect::<Vec<_>>(),
            ["replacementafter replacement"]
        );
        thread
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("first").content(Vec::new()), cx)
            .expect("clear structured content");
        assert_eq!(
            thread.tool_call(&first_id).expect("tool").1.content()[0].to_markdown(cx),
            "raw fallback"
        );
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("first", "after clear"),
                cx,
            )
            .expect("append excludes the raw fallback");
        let (_, first) = thread.tool_call(&first_id).expect("tool");
        assert_eq!(first.content().len(), 1);
        assert_eq!(first.content()[0].to_markdown(cx), "after clear");
        assert_eq!(first.raw_output, Some(json!("raw fallback")));
        assert_eq!(thread.entries().len(), 2);
    });
    assert_eq!(
        *events.borrow(),
        [None, None, Some(0), Some(0), Some(0), Some(0), Some(0)]
    );
}

#[gpui::test]
async fn test_tool_content_chunk_preserves_existing_state(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let id = acp_v2::ToolCallId::new("native");
    let tool_meta = meta_with_tool_name("tool_name");
    let (request_id, mut permission) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization_with_id(
                acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Original")
                    .status(acp_v1::ToolCallStatus::Completed)
                    .meta(tool_meta.clone())
                    .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "allow",
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("legacy permission request");
    thread.update(cx, |thread, cx| {
        let buffer = cx.new(|cx| Buffer::local("native content", cx));
        let diff = cx.new(|cx| Diff::new(buffer, cx));
        thread
            .update_tool_call(
                ToolCallUpdateDiff {
                    id: id.clone(),
                    diff: diff.clone(),
                },
                cx,
            )
            .expect("native diff ownership");
        thread.push_assistant_content_block("visible".into(), false, cx);
        thread.push_assistant_content_block(" buffered".into(), false, cx);
        let (_, target) = thread
            .streaming_content_target(None, false, false)
            .expect("assistant streaming target");
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("native", "appended"),
                cx,
            )
            .expect("historical native append");
        let (_, call) = thread.tool_call(&id).expect("native tool");
        assert_eq!(call.diffs().next(), Some(&diff));
        assert_eq!(call.content().len(), 2);
        assert_eq!(call.authorization_id(), Some(request_id));
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert_eq!(call.meta.as_ref(), Some(&tool_meta));
        assert!(thread.streaming_text_buffer.is_some());
        assert_eq!(target.markdown.read(cx).source(), "visible");
        thread
            .append_tool_call_content_chunk(
                acp_v2::ToolCallContentChunk::new("new-boundary", "new row"),
                cx,
            )
            .expect("new row flushes streaming text");
        assert!(thread.streaming_text_buffer.is_none());
        assert_eq!(target.markdown.read(cx).source(), "visible buffered");
    });
    assert!((&mut permission).now_or_never().is_none());
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(request_id, cx)
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
    cx.run_until_parked();
}

#[gpui::test]
async fn test_tool_call_for_subagent_is_its_latest_run(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        for (id, status) in [
            ("first-run", acp_v1::ToolCallStatus::Failed),
            ("resumed-run", acp_v1::ToolCallStatus::InProgress),
        ] {
            thread
                .upsert_tool_call(
                    acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id), "Run subagent")
                        .status(status)
                        .meta(acp_v1::Meta::from_iter([(
                            SUBAGENT_SESSION_INFO_META_KEY.into(),
                            json!({"session_id": "child", "message_start_index": 0}),
                        )])),
                    cx,
                )
                .expect("tool call");
        }
        let latest = thread
            .tool_call_for_subagent(&acp_v2::SessionId::new("child"))
            .expect("the subagent has a tool call");
        assert_eq!(latest.id, acp_v2::ToolCallId::new("resumed-run"));
        assert_eq!(latest.status(), ToolCallStatus::InProgress);
    });
}

#[gpui::test]
async fn test_tool_patch_metadata_policy_preserves_legacy_hints_and_clears_v2_hints(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let id = acp_v2::ToolCallId::new("metadata");
        let meta = acp_v1::Meta::from_iter([
            (TOOL_NAME_META_KEY.into(), json!("legacy_name")),
            (
                SUBAGENT_SESSION_INFO_META_KEY.into(),
                json!({"session_id": "child", "message_start_index": 0}),
            ),
            ("opaque".into(), json!({"keep": ["all", "values"]})),
        ]);
        thread
            .upsert_tool_call(
                acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "").meta(meta.clone()),
                cx,
            )
            .expect("legacy creation");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.name, None);
        assert_eq!(call.tool_name.as_deref(), Some("legacy_name"));
        assert!(call.subagent_session_info.is_some());
        assert_eq!(call.meta.as_ref(), Some(&meta));

        let newer_meta = acp_v1::Meta::from_iter([("opaque".into(), json!({"new": true}))]);
        thread
            .update_tool_call(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new(),
                )
                .meta(newer_meta.clone()),
                cx,
            )
            .expect("legacy metadata update");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.meta.as_ref(), Some(&newer_meta));
        assert_eq!(call.tool_name.as_deref(), Some("legacy_name"));
        assert!(call.subagent_session_info.is_some());
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("metadata").meta(acp_v2::Meta::new()),
                cx,
            )
            .expect("empty metadata patch");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.meta.as_ref(), Some(&newer_meta));
        assert_eq!(call.tool_name.as_deref(), Some("legacy_name"));
        assert!(call.subagent_session_info.is_some());
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("metadata").meta(None::<acp_v2::Meta>),
                cx,
            )
            .expect("explicit metadata clear");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.meta, None);
        assert_eq!(call.tool_name, None);
        assert!(call.subagent_session_info.is_none());
        assert_eq!(call.label.read(cx).source(), "Tool call");
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("metadata")
                    .name("first_class")
                    .meta(meta),
                cx,
            )
            .expect("first-class name wins");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.tool_name.as_deref(),
            Some("first_class")
        );
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("metadata").meta(None::<acp_v2::Meta>),
                cx,
            )
            .expect("clear metadata without clearing name");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.meta, None);
        assert_eq!(call.name.as_deref(), Some("first_class"));
        assert_eq!(call.tool_name.as_deref(), Some("first_class"));
        assert!(call.subagent_session_info.is_none());
    });
}
