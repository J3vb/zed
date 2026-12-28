use super::*;

#[gpui::test]
async fn test_tool_ids_preserve_identity_across_legacy_and_v2_updates(cx: &mut TestAppContext) {
    init_test(cx);
    for value in ["", "tool/ \0 雪 😀"] {
        let thread = new_test_thread(cx).await;
        let backing: Arc<str> = value.into();
        let id = acp_v2::ToolCallId::new(backing.clone());
        let wire_id = acp_v1::ToolCallId::new(backing.clone());
        thread.update(cx, |thread, cx| {
            thread
                .upsert_tool_call(
                    acp_v1::ToolCall::new(wire_id.clone(), "Legacy tool")
                        .raw_input(json!({"retain": true})),
                    cx,
                )
                .expect("legacy tool");
            let (_, call) = thread.tool_call(&id).expect("canonical tool");
            assert!(Arc::ptr_eq(&call.id.0, &backing));

            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new(acp_v2::ToolCallId::new(value)).title("V2 patch"),
                    cx,
                )
                .expect("v2 patch targets legacy tool");
            thread
                .append_tool_call_content_chunk(
                    acp_v2::ToolCallContentChunk::new(acp_v2::ToolCallId::new(value), "chunk"),
                    cx,
                )
                .expect("v2 chunk targets legacy tool");
            thread
                .update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        wire_id.clone(),
                        acp_v1::ToolCallUpdateFields::new().title("Legacy patch"),
                    ),
                    cx,
                )
                .expect("legacy patch targets canonical tool");

            assert_eq!(thread.entries().len(), 1);
            let (_, call) = thread.tool_call(&id).expect("same canonical tool");
            assert_eq!(call.id, id);
            assert!(Arc::ptr_eq(&call.id.0, &backing));
            assert_eq!(call.title.as_deref(), Some("Legacy patch"));
            assert_eq!(call.raw_input, Some(json!({"retain": true})));
            assert_eq!(call.content().len(), 1);
            assert_eq!(
                call.content()
                    .first()
                    .and_then(ToolCallContent::markdown)
                    .expect("chunk markdown")
                    .read(cx)
                    .source(),
                "chunk",
            );
        });

        let (request_id, response) = request_test_permission_with_id(&thread, id.clone(), cx);
        thread.update(cx, |thread, cx| {
            let permission_id = thread
                .permission_request(request_id)
                .and_then(PermissionRequest::legacy_tool_call_id)
                .expect("legacy permission has canonical tool identity");
            assert_eq!(permission_id, &id);
            assert!(Arc::ptr_eq(&permission_id.0, &backing));
            thread.cancel_tool_call_authorization(&id, cx);
        });
        assert!(matches!(
            response.await,
            RequestPermissionOutcome::Cancelled
        ));
    }
}

#[test]
fn test_legacy_tool_enum_translations_preserve_known_values() {
    for kind in [
        acp_v1::ToolKind::Read,
        acp_v1::ToolKind::Edit,
        acp_v1::ToolKind::Delete,
        acp_v1::ToolKind::Move,
        acp_v1::ToolKind::Search,
        acp_v1::ToolKind::Execute,
        acp_v1::ToolKind::Think,
        acp_v1::ToolKind::Fetch,
        acp_v1::ToolKind::SwitchMode,
        acp_v1::ToolKind::Other,
    ] {
        assert_eq!(
            serde_json::to_value(tool_kind_from_v1(kind).expect("known kind")).expect("v2 kind"),
            serde_json::to_value(kind).expect("v1 kind"),
        );
    }
    for status in [
        acp_v1::ToolCallStatus::Pending,
        acp_v1::ToolCallStatus::InProgress,
        acp_v1::ToolCallStatus::Completed,
        acp_v1::ToolCallStatus::Failed,
    ] {
        assert_eq!(
            serde_json::to_value(tool_status_from_v1(status).expect("known status"))
                .expect("v2 status"),
            serde_json::to_value(status).expect("v1 status"),
        );
    }
}

#[gpui::test]
async fn test_skipped_legacy_tool_enums_preserve_current_state(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let id = acp_v2::ToolCallId::new("kept");
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("kept")
                    .kind(acp_v2::ToolKind::Execute)
                    .status(acp_v2::ToolCallStatus::Completed),
                cx,
            )
            .expect("known state");
        assert!(legacy_tool_field::<acp_v2::ToolKind>(None).is_undefined());
        assert!(legacy_tool_field::<acp_v2::ToolCallStatus>(None).is_undefined());
        thread
            .upsert_tool_call_inner(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new().title("updated title"),
                ),
                None,
                cx,
            )
            .expect("no translated kind or status");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.reported_kind, Some(acp_v2::ToolKind::Execute));
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert_eq!(call.status(), ToolCallStatus::Completed);
        assert_eq!(call.local_status, None);
        assert_eq!(call.label.read(cx).source(), "updated title");
        thread
            .update_tool_call(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0),
                    acp_v1::ToolCallUpdateFields::new().kind(acp_v1::ToolKind::Other),
                ),
                cx,
            )
            .expect("Other is a supported explicit value");
        assert_eq!(thread.entries().len(), 1);
        let languages = thread.project.read(cx).languages().clone();
        let empty = ToolCall::from_patch(
            "fallback".into(),
            ToolCallPatch::legacy(acp_v1::ToolCallUpdateFields::new(), None),
            ToolCallOrigin::AcpV1,
            languages,
            ToolTerminalResolver::registered(&thread.terminals),
            cx,
        )
        .expect("missing enums use display fallbacks");
        assert_eq!(empty.reported_kind, None);
        assert_eq!(empty.reported_status, None);
        assert_eq!(empty.kind(), &acp_v2::ToolKind::Other);
        assert_eq!(empty.status(), ToolCallStatus::Pending);
        let (_, call) = thread
            .tool_call(&acp_v2::ToolCallId::new("kept"))
            .expect("tool");
        assert_eq!(call.reported_kind, Some(acp_v2::ToolKind::Other));
        assert_eq!(call.status(), ToolCallStatus::Completed);
    });
}

#[gpui::test]
async fn test_tool_patch_preserves_unknown_values_and_applies_field_clears(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let id = acp_v2::ToolCallId::new("patch");
        thread
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("patch"), cx)
            .expect("ID-only upsert");
        let (_, call) = thread.tool_call(&id).expect("new tool");
        assert_eq!(call.reported_kind, None);
        assert_eq!(call.reported_status, None);
        assert_eq!(call.status(), ToolCallStatus::Pending);
        assert_eq!(call.label.read(cx).source(), "Tool call");
        assert!(call.content().is_empty());

        thread
            .upsert_wire_tool_call(
                serde_json::from_value(json!({
                    "toolCallId": "patch",
                    "title": "**Title**",
                    "name": "named",
                    "kind": "_future_kind",
                    "status": "_future_status",
                    "content": [{
                        "type": "content",
                        "content": {"type": "text", "text": "body", "_meta": {"block": true}},
                        "_meta": {"envelope": true}
                    }],
                    "rawInput": {"nested": [1, {"value": "input"}]},
                    "rawOutput": "fallback",
                    "_meta": {"opaque": {"nested": [1, 2]}}
                }))
                .expect("SDK patch"),
                cx,
            )
            .expect("populated upsert");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(
            call.reported_kind,
            Some(acp_v2::ToolKind::Unknown("_future_kind".into()))
        );
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Other("_future_status".into()))
        );
        assert_eq!(call.status(), ToolCallStatus::InProgress);
        assert_eq!(call.name.as_deref(), Some("named"));
        assert_eq!(
            serde_json::to_value(&call.meta).expect("metadata"),
            json!({"opaque": {"nested": [1, 2]}})
        );
        let [
            ToolCallContent::Text {
                markdown,
                fragments,
            },
        ] = call.content()
        else {
            panic!("one text block");
        };
        let [fragment] = fragments.as_slice() else {
            panic!("one protocol content item")
        };
        assert_eq!(
            serde_json::to_value(&fragment.content).expect("source"),
            json!({"text": "body", "_meta": {"block": true}})
        );
        assert_eq!(
            serde_json::to_value(&fragment.meta).expect("envelope"),
            json!({"envelope": true})
        );
        let label = call.label.clone();
        let output = markdown.clone();
        let input = call.raw_input_markdown.clone().expect("input");

        for patch in [
            json!({"toolCallId": "patch"}),
            json!({"toolCallId": "patch", "_meta": {}}),
        ] {
            thread
                .upsert_wire_tool_call(serde_json::from_value(patch).expect("patch"), cx)
                .expect("metadata-only update");
            let (_, call) = thread.tool_call(&id).expect("tool");
            assert_eq!(call.label, label);
            assert_eq!(call.content()[0].markdown(), Some(&output));
            assert_eq!(call.raw_input_markdown.as_ref(), Some(&input));
            assert_eq!(output.read(cx).source(), "body");
        }
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.meta,
            Some(
                serde_json::from_value(json!({"opaque": {"nested": [1, 2]}}))
                    .expect("retained metadata")
            )
        );
        thread
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("patch").title("  "), cx)
            .expect("whitespace title");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.title.as_deref(), Some("  "));
        assert_eq!(call.label.read(cx).source(), "named");

        thread
            .upsert_wire_tool_call(
                serde_json::from_value(json!({
                    "toolCallId": "patch",
                    "title": null, "name": null, "kind": null, "status": null,
                    "content": null, "rawInput": null, "_meta": null
                }))
                .expect("clear patch"),
                cx,
            )
            .expect("clear optional fields");
        let (_, call) = thread.tool_call(&id).expect("tool survives clear");
        assert_eq!(call.title, None);
        assert_eq!(call.name, None);
        assert_eq!(call.tool_name, None);
        assert_eq!(call.reported_kind, None);
        assert_eq!(call.reported_status, None);
        assert_eq!(call.meta, None);
        assert_eq!(call.raw_input, None);
        assert!(call.raw_input_markdown.is_none());
        assert_eq!(call.raw_output, Some(json!("fallback")));
        assert_eq!(call.content()[0].to_markdown(cx), "fallback");
        let ToolCallContent::ContentBlock { block, .. } = &call.content()[0] else {
            panic!("derived raw-output fallback");
        };
        assert!(block.source.is_none());
        assert_eq!(thread.entries().len(), 1);
        thread
            .upsert_wire_tool_call(
                serde_json::from_value(json!({"toolCallId": "patch", "rawOutput": null}))
                    .expect("raw clear"),
                cx,
            )
            .expect("clear retained raw output");
        assert!(thread.tool_call(&id).expect("tool").1.content().is_empty());
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("patch")
                    .content(vec!["refilled".into()])
                    .status(acp_v2::ToolCallStatus::Completed),
                cx,
            )
            .expect("refill existing record");
        let (index, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(index, 0);
        assert_eq!(call.content()[0].to_markdown(cx), "refilled");
        assert_eq!(call.status(), ToolCallStatus::Completed);
    });
}
