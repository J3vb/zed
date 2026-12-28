use super::*;

#[gpui::test]
async fn test_v2_entity_metadata_patches_by_key(cx: &mut TestAppContext) {
    init_test(cx);
    let mut messages = Vec::new();
    for kind in [
        MessageKind::User,
        MessageKind::Assistant,
        MessageKind::Thought,
        MessageKind::Session,
    ] {
        messages.push((kind, new_test_thread(cx).await));
    }
    let thread = new_test_thread(cx).await;
    let snapshot_meta: acp_v2::Meta =
        serde_json::from_value(json!({"literal": null})).expect("snapshot metadata");
    let block = acp_v2::ContentBlock::Text(
        acp_v2::TextContent::new("snapshot").meta(snapshot_meta.clone()),
    );
    for (patch, expected) in [
        (None, json!(null)),
        (
            Some(
                json!({"keep": 1, "remove": true, "absent": null, "nested": {"old": 1, "literal": null}}),
            ),
            json!({"keep": 1, "remove": true, "nested": {"old": 1, "literal": null}}),
        ),
        (
            Some(json!({"remove": null, "added": [], "nested": {"new": 2, "literal": null}})),
            json!({"keep": 1, "added": [], "nested": {"new": 2, "literal": null}}),
        ),
        (
            Some(json!({})),
            json!({"keep": 1, "added": [], "nested": {"new": 2, "literal": null}}),
        ),
        (
            None,
            json!({"keep": 1, "added": [], "nested": {"new": 2, "literal": null}}),
        ),
        (
            Some(json!({"keep": null, "nested": null})),
            json!({"added": []}),
        ),
        (Some(json!(null)), json!(null)),
        (
            Some(json!({"gone": null, "last": {"literal": null}})),
            json!({"last": {"literal": null}}),
        ),
    ] {
        let metadata = patch.map_or(MaybeUndefined::Undefined, |patch| {
            serde_json::from_value::<MaybeUndefined<acp_v2::Meta>>(patch).expect("metadata patch")
        });
        let expected: Option<acp_v2::Meta> =
            serde_json::from_value(expected).expect("expected stored metadata");
        for (kind, message) in &messages {
            message.update(cx, |thread, cx| {
                match kind {
                    MessageKind::User => thread.upsert_user_message(
                        acp_v2::UserMessage::new("metadata")
                            .content(vec![block.clone()])
                            .meta(metadata.clone()),
                        cx,
                    ),
                    MessageKind::Assistant => thread.upsert_assistant_message(
                        acp_v2::AgentMessage::new("metadata")
                            .content(vec![block.clone()])
                            .meta(metadata.clone()),
                        cx,
                    ),
                    MessageKind::Thought => thread.upsert_thought(
                        acp_v2::AgentThought::new("metadata")
                            .content(vec![block.clone()])
                            .meta(metadata.clone()),
                        cx,
                    ),
                    MessageKind::Session => thread.upsert_session_message(
                        acp_v2::SessionMessage::new("metadata")
                            .content(vec![block.clone()])
                            .meta(metadata.clone()),
                        cx,
                    ),
                }
                .expect("message upsert");
                let (_, content, stored) = only_keyed_message(thread);
                assert_eq!(stored, &expected, "{kind:?}");
                assert_eq!(content.source_blocks(), std::slice::from_ref(&block));
                append_keyed_chunk(
                    thread,
                    *kind,
                    acp_v2::ContentChunk::new("chunk".into(), "metadata")
                        .meta(snapshot_meta.clone()),
                    cx,
                )
                .expect("message chunk");
                assert_eq!(only_keyed_message(thread).2, &expected);
            });
        }
        thread.update(cx, |thread, cx| {
            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("metadata").meta(metadata.clone()),
                    cx,
                )
                .expect("tool upsert");
            assert_eq!(
                thread.tool_call(&"metadata".into()).expect("tool").1.meta,
                expected
            );
            thread
                .upsert_display_terminal(
                    "metadata".into(),
                    DisplayTerminalPatch {
                        capabilities: Default::default(),
                        meta: metadata.clone(),
                        output: MaybeUndefined::Value(DisplayTerminalOutput {
                            data: b"snapshot".to_vec(),
                            meta: Some(snapshot_meta.clone()),
                        }),
                        exit_status: MaybeUndefined::Value(
                            acp_v2::TerminalExitStatus::new().meta(snapshot_meta.clone()),
                        ),
                        ..Default::default()
                    },
                    cx,
                )
                .expect("terminal upsert");
            let terminal = thread.terminal("metadata".into()).expect("terminal");
            let terminal = terminal.read(cx);
            let display = terminal.display_state().expect("display");
            assert_eq!(display.meta, expected);
            assert_eq!(display.output_meta.as_ref(), Some(&snapshot_meta));
            assert_eq!(
                terminal
                    .output()
                    .expect("exit snapshot")
                    .exit_status
                    .meta
                    .as_ref(),
                Some(&snapshot_meta)
            );
            thread.upsert_context_compaction_update(
                acp_v2::CompactionUpdate::new("metadata")
                    .status(acp_v2::CompactionStatus::InProgress)
                    .summary(vec![block.clone()])
                    .meta(metadata.clone()),
                cx,
            );
            let compaction = thread
                .entries
                .iter()
                .find_map(|entry| match entry {
                    AgentThreadEntry::ContextCompaction(compaction) => Some(compaction),
                    _ => None,
                })
                .expect("compaction");
            assert_eq!(compaction.meta, expected);
            assert_eq!(
                compaction.summary.source_blocks(),
                std::slice::from_ref(&block)
            );
            thread.append_context_compaction_summary(
                acp_v2::CompactionSummaryChunk::new("metadata", "chunk".into())
                    .meta(snapshot_meta.clone()),
                cx,
            );
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().meta(metadata), cx);
            assert_eq!(thread.session_info().meta, expected);
        });
    }
    let permission = thread.update(cx, |thread, cx| {
        let permission = thread
            .request_tool_call_update_authorization_with_id(
                acp_v2::ToolCallUpdate::new("metadata").meta(
                    serde_json::from_value::<acp_v2::Meta>(json!({"permission": true}))
                        .expect("permission metadata"),
                ),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "allow",
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
            .expect("permission subject");
        assert_eq!(
            thread.tool_call(&"metadata".into()).expect("tool").1.meta,
            Some(
                serde_json::from_value(json!({"last": {"literal": null}, "permission": true}))
                    .expect("merged permission metadata")
            )
        );
        thread.cancel_permission_request(permission.0, cx);
        permission.1
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
}

#[gpui::test]
async fn test_v1_compaction_metadata_keeps_replacement_semantics(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    for (patch, expected) in [
        (
            json!({"_meta": {"first": 1, "literal": null}}),
            json!({"first": 1, "literal": null}),
        ),
        (
            json!({"_meta": {"replacement": 2}}),
            json!({"replacement": 2}),
        ),
        (json!({"_meta": {}}), json!({})),
        (json!({}), json!({})),
        (json!({"_meta": null}), json!(null)),
    ] {
        thread.update(cx, |thread, cx| {
            let mut patch = patch;
            let fields = patch.as_object_mut().expect("update object");
            fields.insert("compactionId".into(), json!("legacy"));
            fields.insert("status".into(), json!("in_progress"));
            thread
                .handle_session_update(
                    acp_v1::SessionUpdate::CompactionUpdate(
                        serde_json::from_value(patch).expect("v1 compaction"),
                    ),
                    cx,
                )
                .expect("legacy update");
            let Some(AgentThreadEntry::ContextCompaction(compaction)) = thread.entries.first()
            else {
                panic!("compaction");
            };
            assert_eq!(
                serde_json::to_value(&compaction.meta).expect("metadata JSON"),
                expected
            );
        });
    }
}
