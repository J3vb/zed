use super::*;

#[gpui::test]
async fn test_native_permission_replacement_retains_continuation_and_owner(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let id = acp_v2::ToolCallId::new("native-permission");
    thread.update(cx, |thread, cx| {
        thread
            .upsert_local_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .title("Native tool")
                    .status(acp_v2::ToolCallStatus::InProgress),
                cx,
            )
            .expect("native tool");
    });
    let options = PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
        "allow",
        "Allow",
        acp_v2::PermissionOptionKind::AllowOnce,
    )]);
    let (old_owner, old_response) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_update_authorization_with_id(
                acp_v2::ToolCallUpdate::new(id.clone()),
                options.clone(),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("first request");
    let (new_owner, response) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_update_authorization_with_id(
                acp_v2::ToolCallUpdate::new(id.clone()).status(acp_v2::ToolCallStatus::Completed),
                options,
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("replacement captures underlying progress before descriptive completion");
    assert_ne!(old_owner, new_owner);
    assert!(matches!(
        old_response.await,
        RequestPermissionOutcome::Cancelled
    ));
    thread.update(cx, |thread, cx| {
        assert!(thread.permission_request(old_owner).is_none());
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.authorization_id(), Some(new_owner));
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert_eq!(
            call.permission_status(),
            Some(acp_v2::ToolCallStatus::InProgress)
        );
        thread.authorize_permission_request(
            new_owner,
            SelectedPermissionOutcome::new("allow".into(), acp_v2::PermissionOptionKind::AllowOnce),
            cx,
        );
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.status(), ToolCallStatus::InProgress);
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert!(call.authorization_id().is_none());
        assert!(thread.permission_request(new_owner).is_none());
        assert!(thread.pending_permission_requests().next().is_none());
    });
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Selected(_)
    ));
}

#[gpui::test]
async fn test_native_permission_cancellation_and_reported_completion(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let id = acp_v2::ToolCallId::new("native-permission");
    let options = PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
        "allow",
        "Allow",
        acp_v2::PermissionOptionKind::AllowOnce,
    )]);
    let (owner, response) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_update_authorization_with_id(
                acp_v2::ToolCallUpdate::new(id.clone()),
                options.clone(),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("ID-only request creates native tool with client fallback defaults");
    thread.update(cx, |thread, cx| {
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.title, None);
        assert_eq!(call.reported_kind, None);
        assert_eq!(call.reported_status, None);
        assert_eq!(call.kind(), &acp_v2::ToolKind::Other);
        assert_eq!(
            call.permission_status(),
            Some(acp_v2::ToolCallStatus::Pending)
        );
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
        thread.cancel_permission_request(owner, cx);
    });
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Cancelled
    ));
    thread.read_with(cx, |thread, _| {
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.status(), ToolCallStatus::Canceled);
        assert!(call.authorization_id().is_none());
        assert!(thread.permission_request(owner).is_none());
        assert!(thread.pending_permission_requests().next().is_none());
    });
    let response = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_update_authorization(
                acp_v2::ToolCallUpdate::new(id.clone()).status(acp_v2::ToolCallStatus::InProgress),
                options.clone(),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("local canceled state falls back to the incoming continuation");
    thread.update(cx, |thread, cx| {
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.permission_status(),
            Some(acp_v2::ToolCallStatus::InProgress)
        );
        thread.authorize_tool_call(
            id.clone(),
            SelectedPermissionOutcome::new("allow".into(), acp_v2::PermissionOptionKind::AllowOnce),
            cx,
        );
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.status(),
            ToolCallStatus::InProgress
        );
    });
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Selected(_)
    ));
    let (owner, response) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_update_authorization_with_id(
                acp_v2::ToolCallUpdate::new(id.clone()),
                options,
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .expect("request before completion");
    thread.update(cx, |thread, cx| {
        thread
            .update_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .title("Must not mutate")
                    .status(acp_v2::ToolCallStatus::Completed)
                    .content(vec![acp_v2::ToolCallContent::Terminal(
                        acp_v2::Terminal::new("missing"),
                    )]),
                cx,
            )
            .expect_err("missing terminal must not be fabricated");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.status(), ToolCallStatus::Completed);
        assert_eq!(
            call.reported_status,
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert!(call.title.is_none());
        assert!(call.structured_content.is_empty());
        assert!(call.authorization_id().is_none());
        assert!(thread.permission_request(owner).is_none());
        assert!(thread.permission_request_for_tool(&id).is_none());
        assert!(thread.pending_permission_requests().next().is_none());
        assert!(thread.terminals.is_empty());
    });
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Cancelled
    ));
}
