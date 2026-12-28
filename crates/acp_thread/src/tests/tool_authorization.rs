use super::*;

#[gpui::test]
async fn test_tool_reported_status_is_independent_of_local_authorization(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let id = acp_v2::ToolCallId::new("permission");
    let permission = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Authorize").into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "allow",
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("request");
    thread.update(cx, |thread, cx| {
        for status in [json!("_future_status"), serde_json::Value::Null] {
            thread
                .upsert_wire_tool_call(
                    serde_json::from_value(json!({"toolCallId": "permission", "status": status}))
                        .expect("status patch"),
                    cx,
                )
                .expect("nonterminal status");
            let (_, call) = thread.tool_call(&id).expect("tool");
            assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
            let request_id = call.authorization_id().expect("pending request link");
            assert_eq!(
                thread
                    .permission_request(request_id)
                    .expect("pending request")
                    .legacy_tool_call_id(),
                Some(&id)
            );
            assert_eq!(
                serde_json::to_value(&call.reported_status).expect("reported status"),
                status
            );
        }
        thread.cancel_tool_call_authorization(&id, cx);
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.reported_status, None);
        assert_eq!(call.status(), ToolCallStatus::Canceled);
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("permission").status(None::<acp_v2::ToolCallStatus>),
                cx,
            )
            .expect("clear only reported information");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.status(),
            ToolCallStatus::Canceled
        );
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("permission")
                    .status(acp_v2::ToolCallStatus::InProgress),
                cx,
            )
            .expect("new reported progress supersedes local outcome");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.status(),
            ToolCallStatus::InProgress
        );
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));

    let permission = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new(),
                ),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "allow",
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("second request");
    thread.update(cx, |thread, cx| {
        let original_label = thread.tool_call(&id).expect("tool").1.label.clone();
        let result = thread.upsert_wire_tool_call(
            serde_json::from_value(json!({
                "toolCallId": "permission",
                "status": "cancelled",
                "title": "Cancelled command",
                "content": [{"type": "terminal", "terminalId": "missing"}]
            }))
            .expect("cancelled patch"),
            cx,
        );
        result.expect("a missing v2 terminal creates a placeholder");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Cancelled)
        );
        assert_eq!(call.status(), ToolCallStatus::Canceled);
        assert!(call.authorization_id().is_none());
        assert!(thread.permission_request_for_tool(&id).is_none());
        assert_eq!(call.label, original_label);
        assert_eq!(call.label.read(cx).source(), "Cancelled command");
        assert!(call.terminals().next().is_some());
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
}

#[gpui::test]
async fn test_tool_authorization_preserves_legacy_continuation_without_rewriting_reported_status(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for (kind, initial, incoming, expected) in [
        (
            AuthorizationKind::PermissionGrant,
            acp_v1::ToolCallStatus::Pending,
            None,
            ToolCallStatus::InProgress,
        ),
        (
            AuthorizationKind::PermissionGrant,
            acp_v1::ToolCallStatus::InProgress,
            None,
            ToolCallStatus::InProgress,
        ),
        (
            AuthorizationKind::PermissionGrant,
            acp_v1::ToolCallStatus::Completed,
            None,
            ToolCallStatus::Completed,
        ),
        (
            AuthorizationKind::ActionChoice,
            acp_v1::ToolCallStatus::InProgress,
            None,
            ToolCallStatus::InProgress,
        ),
        (
            AuthorizationKind::ActionChoice,
            acp_v1::ToolCallStatus::Completed,
            None,
            ToolCallStatus::InProgress,
        ),
        (
            AuthorizationKind::PermissionGrant,
            acp_v1::ToolCallStatus::InProgress,
            Some(acp_v1::ToolCallStatus::Completed),
            ToolCallStatus::InProgress,
        ),
    ] {
        let thread = new_test_thread(cx).await;
        let id = acp_v2::ToolCallId::new("continuation");
        thread.update(cx, |thread, cx| {
            thread
                .upsert_tool_call(
                    acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Original")
                        .status(initial),
                    cx,
                )
                .expect("initial tool");
        });
        let option_kind = if kind == AuthorizationKind::ActionChoice {
            acp_v2::PermissionOptionKind::RejectOnce
        } else {
            acp_v2::PermissionOptionKind::AllowOnce
        };
        let permission = thread
            .update(cx, |thread, cx| {
                thread.request_tool_call_authorization(
                    acp_v1::ToolCallUpdate::new(
                        acp_v1::ToolCallId::new(id.0.clone()),
                        acp_v1::ToolCallUpdateFields::new().status(incoming),
                    ),
                    PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                        "selected",
                        "Choose",
                        option_kind.clone(),
                    )]),
                    kind,
                    cx,
                )
            })
            .expect("explicit legacy authorization request");
        let reported = tool_status_from_v1(incoming.unwrap_or(initial)).expect("known test status");
        thread.update(cx, |thread, cx| {
            let (_, call) = thread.tool_call(&id).expect("waiting tool");
            assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
            assert_eq!(call.reported_status.as_ref(), Some(&reported));
            assert_eq!(call.permission_status(), tool_status_from_v1(initial));
            thread.authorize_tool_call(
                id.clone(),
                SelectedPermissionOutcome::new("selected".into(), option_kind),
                cx,
            );
            let (_, call) = thread.tool_call(&id).expect("authorized tool");
            assert_eq!(call.status(), expected);
            assert_eq!(call.reported_status.as_ref(), Some(&reported));
            assert!(call.authorization_id().is_none());
            assert!(thread.permission_request_for_tool(&id).is_none());
        });
        assert!(
            matches!(permission.await, RequestPermissionOutcome::Selected(outcome) if outcome.option_id == "selected".into())
        );
        thread.update(cx, |thread, cx| {
            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("continuation")
                        .status(None::<acp_v2::ToolCallStatus>),
                    cx,
                )
                .expect("clear reported state, not the local decision");
            let (_, call) = thread.tool_call(&id).expect("tool");
            assert_eq!(call.reported_status, None);
            assert_eq!(call.status(), expected);
            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("continuation").status(reported),
                    cx,
                )
                .expect("even repeated reported state supersedes a local outcome");
            assert_eq!(thread.tool_call(&id).expect("tool").1.local_status, None);
        });
    }
}
