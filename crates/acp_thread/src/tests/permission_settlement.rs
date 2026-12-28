use super::*;

#[gpui::test]
async fn test_idle_cancel_settles_permissions_without_canceling_other_tools(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let tool_id = acp_v2::ToolCallId::new("idle-permission");
    let unrelated_id = acp_v2::ToolCallId::new("unrelated");
    let (events, _subscription) = track_permission_events(&thread, cx);
    thread.update(cx, |thread, cx| {
        assert!(thread.running_turn.is_none());
        thread
            .upsert_tool_call(
                acp_v1::ToolCall::new(
                    acp_v1::ToolCallId::new(unrelated_id.0.clone()),
                    "Unrelated work",
                )
                .status(acp_v1::ToolCallStatus::InProgress),
                cx,
            )
            .expect("unrelated tool");
    });
    let (id, response) = request_test_permission_with_id(&thread, tool_id.clone(), cx);
    let cancellation = thread.update(cx, |thread, cx| {
        assert!(!thread.is_idle_for_retention());
        let cancellation = thread.cancel(cx);
        assert!(thread.permission_request(id).is_none());
        assert!(thread.permission_request_for_tool(&tool_id).is_none());
        assert_eq!(
            thread.tool_call(&tool_id).expect("tool").1.status(),
            ToolCallStatus::Canceled
        );
        assert_eq!(
            thread
                .tool_call(&unrelated_id)
                .expect("unrelated tool")
                .1
                .status(),
            ToolCallStatus::InProgress
        );
        assert!(thread.is_idle_for_retention());
        cancellation
    });
    cancellation.await.expect("cancellation succeeds");
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Cancelled
    ));
    thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");
    assert_eq!(*events.borrow(), [(true, id), (false, id)]);
}

#[gpui::test]
async fn test_permission_settlement_does_not_depend_on_response_waiter(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, turn) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    let (events, _subscription) = track_permission_events(&thread, cx);
    let first_tool = acp_v2::ToolCallId::new("first");
    let second_tool = acp_v2::ToolCallId::new("second");
    let (first_id, first_response) =
        request_test_permission_with_id(&thread, first_tool.clone(), cx);
    let (second_id, second_response) =
        request_test_permission_with_id(&thread, second_tool.clone(), cx);
    drop(first_response);
    drop(second_response);
    cx.run_until_parked();
    assert_eq!(*events.borrow(), [(true, first_id), (true, second_id)]);
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::RequiresAction
        );
        assert_eq!(
            thread
                .pending_permission_requests()
                .map(|request| request.id)
                .collect::<Vec<_>>(),
            [first_id, second_id]
        );
        assert_eq!(
            thread
                .permission_request_for_tool(&first_tool)
                .expect("first request")
                .id,
            first_id
        );
    });

    thread.update(cx, |thread, cx| {
        thread.authorize_permission_request(
            first_id,
            SelectedPermissionOutcome::new("allow".into(), acp_v2::PermissionOptionKind::AllowOnce),
            cx,
        );
        assert!(thread.permission_request(first_id).is_none());
        assert!(thread.permission_request_for_tool(&first_tool).is_none());
        let (_, call) = thread.tool_call(&first_tool).expect("selected tool");
        assert!(call.authorization_id().is_none());
        assert_eq!(call.status(), ToolCallStatus::InProgress);
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::RequiresAction
        );
        assert_eq!(
            thread
                .pending_permission_requests()
                .map(|request| request.id)
                .collect::<Vec<_>>(),
            [second_id]
        );
    });
    assert_eq!(
        *events.borrow(),
        [(true, first_id), (true, second_id), (false, first_id)]
    );
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(second_id, cx);
        thread.cancel_permission_request(second_id, cx);
        assert!(thread.permission_request(second_id).is_none());
        assert!(thread.permission_request_for_tool(&second_tool).is_none());
        assert_eq!(thread.pending_permission_requests().count(), 0);
        let (_, call) = thread.tool_call(&second_tool).expect("cancelled tool");
        assert!(call.authorization_id().is_none());
        assert_eq!(call.status(), ToolCallStatus::Canceled);
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
    });
    assert_eq!(
        *events.borrow(),
        [
            (true, first_id),
            (true, second_id),
            (false, first_id),
            (false, second_id)
        ]
    );
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    turn.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_replaced_permission_request_cannot_settle_its_successor(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (events, _subscription) = track_permission_events(&thread, cx);
    let tool_id = acp_v2::ToolCallId::new("reused");
    let (old_id, old_response) = request_test_permission_with_id(&thread, tool_id.clone(), cx);
    let (new_id, new_response) = request_test_permission_with_id(&thread, tool_id.clone(), cx);
    assert_ne!(old_id, new_id);
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(old_id, cx);
        thread.authorize_permission_request(
            old_id,
            SelectedPermissionOutcome::new(
                "reject".into(),
                acp_v2::PermissionOptionKind::RejectOnce,
            ),
            cx,
        );
        assert!(thread.permission_request(old_id).is_none());
        assert_eq!(
            thread
                .permission_request_for_tool(&tool_id)
                .expect("replacement request")
                .id,
            new_id
        );
        let (_, call) = thread.tool_call(&tool_id).expect("replacement tool");
        assert_eq!(call.authorization_id(), Some(new_id));
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
    });
    assert!(matches!(
        old_response.await,
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(
        *events.borrow(),
        [(true, old_id), (false, old_id), (true, new_id)]
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .pending_permission_requests()
                .map(|request| request.id)
                .collect::<Vec<_>>(),
            [new_id]
        );
        assert_eq!(
            thread
                .tool_call(&tool_id)
                .expect("replacement tool")
                .1
                .authorization_id(),
            Some(new_id)
        );
    });

    let other_thread = new_test_thread(cx).await;
    let (other_id, other_response) =
        request_test_permission_with_id(&other_thread, tool_id.clone(), cx);
    assert_ne!(other_id, old_id);
    assert_ne!(other_id, new_id);
    other_thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(new_id, cx);
        assert_eq!(
            thread
                .tool_call(&tool_id)
                .expect("other thread tool")
                .1
                .authorization_id(),
            Some(other_id)
        );
        thread.cancel_permission_request(other_id, cx);
    });
    assert!(matches!(
        other_response.await,
        RequestPermissionOutcome::Cancelled
    ));
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(other_id, cx);
        thread.authorize_permission_request(
            new_id,
            SelectedPermissionOutcome::new("allow".into(), acp_v2::PermissionOptionKind::AllowOnce),
            cx,
        );
    });
    assert!(matches!(
        new_response.await,
        RequestPermissionOutcome::Selected(outcome)
            if outcome.option_id == "allow".into()
                && outcome.option_kind == acp_v2::PermissionOptionKind::AllowOnce
    ));
    thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(new_id).is_none());
        assert_eq!(thread.pending_permission_requests().count(), 0);
        let (_, call) = thread.tool_call(&tool_id).expect("selected replacement");
        assert!(call.authorization_id().is_none());
        assert_eq!(call.status(), ToolCallStatus::InProgress);
    });
    assert_eq!(
        *events.borrow(),
        [
            (true, old_id),
            (false, old_id),
            (true, new_id),
            (false, new_id)
        ]
    );
}
