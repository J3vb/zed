use super::*;

#[gpui::test]
async fn test_idle_sleep_prevention_waits_for_all_confirmations(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    let first_id = acp_v2::ToolCallId::new("first-permission");
    let second_id = acp_v2::ToolCallId::new("second-permission");
    let first_permission = request_test_permission(&thread, first_id.clone(), cx);
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    let second_permission = request_test_permission(&thread, second_id.clone(), cx);
    let (elicitation_id, elicitation_response) = request_test_form_elicitation(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    for enabled in [false, true] {
        set_prevent_idle_sleep(enabled, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
    thread.update(cx, |thread, cx| {
        thread
            .update_tool_call(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(first_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new().status(acp_v1::ToolCallStatus::InProgress),
                ),
                cx,
            )
            .expect("tool update should succeed");
        thread.authorize_tool_call(
            second_id,
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("reject"),
                acp_v2::PermissionOptionKind::RejectOnce,
            ),
            cx,
        );
    });
    assert!(matches!(
        second_permission.await,
        RequestPermissionOutcome::Selected(outcome)
            if outcome.option_kind == acp_v2::PermissionOptionKind::RejectOnce
    ));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
    });
    assert_eq!(
        elicitation_response.await.action,
        acp_v2::ElicitationAction::Decline
    );
    cx.run_until_parked();
    assert!(thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            first_id,
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });
    assert!(matches!(
        first_permission.await,
        RequestPermissionOutcome::Selected(outcome)
            if outcome.option_kind == acp_v2::PermissionOptionKind::AllowOnce
    ));
    cx.run_until_parked();
    assert!(!thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_idle_sleep_prevention_resumes_after_permission_cancellation_or_terminal_update(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for status in [
        None,
        Some(acp_v1::ToolCallStatus::Completed),
        Some(acp_v1::ToolCallStatus::Failed),
    ] {
        let thread = new_test_thread(cx).await;
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
        let tool_call_id = acp_v2::ToolCallId::new("permission");
        let permission = request_test_permission(&thread, tool_call_id.clone(), cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);

        thread.update(cx, |thread, cx| {
            if let Some(status) = status {
                thread
                    .handle_session_update(
                        acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                            acp_v1::ToolCallId::new(tool_call_id.0),
                            acp_v1::ToolCallUpdateFields::new().status(status),
                        )),
                        cx,
                    )
                    .expect("terminal tool update should succeed");
            } else {
                thread.cancel_tool_call_authorization(&tool_call_id, cx);
            }
        });
        assert!(matches!(
            permission.await,
            RequestPermissionOutcome::Cancelled
        ));
        cx.run_until_parked();
        assert!(!thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
        assert_eq!(cx.active_idle_sleep_preventions(), 1, "status: {status:?}");

        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("turn should still be running");
        request.await.expect("turn should complete");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}

#[gpui::test]
async fn test_permission_suspends_pending_idle_sleep_prevention(cx: &mut TestAppContext) {
    init_test(cx);
    cx.set_idle_sleep_prevention_delay(Duration::from_secs(2));
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    let tool_call_id = acp_v2::ToolCallId::new("permission");
    let permission = request_test_permission(&thread, tool_call_id.clone(), cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.read_with(cx, |thread, _| {
        assert!(thread.is_waiting_for_confirmation());
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Inactive
        ));
    });

    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_call_id,
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Selected(_)
    ));
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_cancel_elicitation_after_waiter_drops_resumes_idle_sleep_prevention(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    let (elicitation_id, response) = request_test_form_elicitation(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    drop(response);
    cx.run_until_parked();

    thread.update(cx, |thread, cx| {
        thread.cancel_elicitation(&elicitation_id, cx)
    });
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        let (_, elicitation) = thread.elicitation(&elicitation_id).expect("elicitation");
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
        assert!(!thread.is_waiting_for_confirmation());
        assert_eq!(thread.status(), ThreadStatus::Generating);
    });
    assert_eq!(
        cx.active_idle_sleep_preventions(),
        1,
        "cancelling the request must refresh generation state even without a response waiter"
    );

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_idle_sleep_prevention_resumes_after_form_elicitation(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    for action in [
        acp_v2::ElicitationAction::Accept(acp_v2::ElicitationAcceptAction::new()),
        acp_v2::ElicitationAction::Decline,
        acp_v2::ElicitationAction::Cancel,
    ] {
        let (elicitation_id, response) = request_test_form_elicitation(&thread, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        assert_eq!(
            thread.read_with(cx, |thread, _| thread.status()),
            ThreadStatus::Generating
        );

        thread.update(cx, |thread, cx| {
            thread.respond_to_elicitation(
                &elicitation_id,
                acp_v2::CreateElicitationResponse::new(action.clone()),
                cx,
            );
        });
        assert_eq!(response.await.action, action);
        cx.run_until_parked();
        assert!(!thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
        assert_eq!(cx.active_idle_sleep_preventions(), 1);

        thread.update(cx, |thread, cx| {
            thread.respond_to_elicitation(
                &elicitation_id,
                acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Cancel),
                cx,
            );
        });
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
    }

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_idle_sleep_prevention_resumes_after_url_elicitation(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    for (url_id, accept) in [("accepted", true), ("canceled", false)] {
        let url_id = acp_v2::ElicitationId::new(url_id);
        let (entry_id, response) = thread.update(cx, |thread, cx| {
            thread
                .request_elicitation_with_id(
                    acp_v2::CreateElicitationRequest::new(
                        acp_v2::ElicitationUrlMode::new(
                            acp_v2::ElicitationSessionScope::new(thread.session_id().clone()),
                            url_id.clone(),
                            "https://example.com/complete",
                        ),
                        "Complete this in the browser",
                    ),
                    cx,
                )
                .expect("URL elicitation should succeed")
        });
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        thread.update(cx, |thread, cx| {
            thread.complete_url_elicitation(&url_id, cx)
        });
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);

        let expected_action = if accept {
            acp_v2::ElicitationAction::Accept(acp_v2::ElicitationAcceptAction::new())
        } else {
            acp_v2::ElicitationAction::Cancel
        };
        thread.update(cx, |thread, cx| {
            if accept {
                thread.respond_to_elicitation(
                    &entry_id,
                    acp_v2::CreateElicitationResponse::new(expected_action.clone()),
                    cx,
                );
            } else {
                thread.cancel_elicitation(&entry_id, cx);
            }
        });
        assert_eq!(response.await.action, expected_action);
        cx.run_until_parked();
        assert!(!thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
        assert_eq!(cx.active_idle_sleep_preventions(), 1);

        thread.update(cx, |thread, cx| {
            thread.complete_url_elicitation(&url_id, cx)
        });
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
    }

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_confirmation_resolution_does_not_reacquire_idle_sleep_prevention_after_cancel(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    let tool_call_id = acp_v2::ToolCallId::new("permission");
    let (permission_id, permission) =
        request_test_permission_with_id(&thread, tool_call_id.clone(), cx);
    let (elicitation_id, elicitation_response) = request_test_form_elicitation(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
    thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(permission_id).is_none());
        assert!(thread.permission_request_for_tool(&tool_call_id).is_none());
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert!(
            thread
                .tool_call(&tool_call_id)
                .expect("cancelled tool")
                .1
                .authorization_id()
                .is_none()
        );
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(
        elicitation_response.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_call_id,
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.status()),
        ThreadStatus::Idle
    );
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    complete
        .send(Ok(acp_v1::PromptResponse::new(
            acp_v1::StopReason::Cancelled,
        )))
        .expect("backend should still be running");
    cancel.await.expect("cancellation succeeds");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}
