use super::*;

#[gpui::test]
async fn test_legacy_tool_update_id_shares_backing_arc(cx: &mut TestAppContext) {
    init_test(cx);
    for value in ["", "tool/ \0 雪 😀"] {
        let thread = new_test_thread(cx).await;
        thread.update(cx, |thread, cx| {
            let backing: Arc<str> = value.into();
            let wire_id = acp_v1::ToolCallId::new(backing.clone());
            thread
                .update_tool_call(
                    acp_v1::ToolCallUpdate::new(
                        wire_id.clone(),
                        acp_v1::ToolCallUpdateFields::new(),
                    ),
                    cx,
                )
                .expect("legacy update creates the failed placeholder");
            let (_, call) = thread
                .tool_call(&acp_v2::ToolCallId::new(value))
                .expect("canonical tool");
            assert_eq!(&call.id, &acp_v2::ToolCallId::new(value));
            assert!(Arc::ptr_eq(&call.id.0, &backing));
            assert_eq!(
                serde_json::to_value(&call.id).expect("canonical ID"),
                serde_json::to_value(&wire_id).expect("wire ID"),
            );
        });
    }
}

#[test]
fn test_subagent_session_info_preserves_legacy_serialization() {
    for value in ["", "session/ \0 雪 😀"] {
        for message_end_index in [None, Some(7)] {
            let wire_id = acp_v1::SessionId::new(value);
            let mut wire = json!({
                "session_id": wire_id,
                "message_start_index": 3,
            });
            if let Some(message_end_index) = message_end_index {
                wire["message_end_index"] = json!(message_end_index);
            }
            let info: SubagentSessionInfo =
                serde_json::from_value(wire.clone()).expect("legacy session metadata");
            assert_eq!(info.session_id, acp_v2::SessionId::new(value));
            assert_eq!(info.message_start_index, 3);
            assert_eq!(info.message_end_index, message_end_index);
            assert_eq!(serde_json::to_value(info).expect("session metadata"), wire);
        }
    }
}

#[gpui::test]
async fn test_native_tool_updates_preserve_json_null(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let id = acp_v2::ToolCallId::new("native");
        thread
            .upsert_local_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .raw_input(json!({"input": true}))
                    .raw_output(json!({"output": true})),
                cx,
            )
            .expect("native creation");
        thread
            .update_tool_call(acp_v2::ToolCallUpdate::new(id.clone()), cx)
            .expect("omitted raw fields preserve native state");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.raw_input, Some(json!({"input": true})));
        assert_eq!(call.raw_output, Some(json!({"output": true})));

        thread
            .update_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .raw_input(json!(null))
                    .raw_output(json!(null)),
                cx,
            )
            .expect("JSON null remains data in a typed update");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.raw_input, Some(json!(null)));
        assert_eq!(call.raw_output, Some(json!(null)));

        thread
            .update_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .raw_input(None)
                    .raw_output(None),
                cx,
            )
            .expect("explicit clear removes raw fields");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert!(call.raw_input.is_none());
        assert!(call.raw_output.is_none());
    });
}
