use super::*;

#[gpui::test]
async fn test_v2_terminal_reference_settles_only_its_permission(cx: &mut TestAppContext) {
    init_test(cx);
    for status in [
        acp_v2::ToolCallStatus::Completed,
        acp_v2::ToolCallStatus::Failed,
        acp_v2::ToolCallStatus::Cancelled,
    ] {
        let thread = new_test_thread(cx).await;
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
        let first_id = acp_v2::ToolCallId::new("first");
        let second_id = acp_v2::ToolCallId::new("second");
        let first_permission = request_test_permission(&thread, first_id.clone(), cx);
        let second_permission = request_test_permission(&thread, second_id.clone(), cx);
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        let updated_entries = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            cx.subscribe(&thread, {
                let updated_entries = updated_entries.clone();
                move |_, event, _| {
                    if let AcpThreadEvent::EntryUpdated(index) = event {
                        updated_entries.borrow_mut().push(*index);
                    }
                }
            })
        });
        let first_index = thread.update(cx, |thread, cx| {
            let (index, first) = thread.tool_call(&first_id).expect("first tool");
            let original_label = first.label.clone();
            thread
                .upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("first")
                        .status(status.clone())
                        .title("Terminal result")
                        .content(vec![acp_v2::ToolCallContent::Terminal(
                            acp_v2::Terminal::new("unseen"),
                        )]),
                    cx,
                )
                .expect("unseen terminal references create placeholders");
            let (_, first) = thread.tool_call(&first_id).expect("updated tool");
            assert_eq!(first.reported_status.as_ref(), Some(&status));
            assert!(first.authorization_id().is_none());
            assert!(thread.permission_request_for_tool(&first_id).is_none());
            assert_eq!(first.label, original_label);
            assert_eq!(first.label.read(cx).source(), "Terminal result");
            let terminal = first.terminals().next().expect("terminal placeholder");
            assert_eq!(terminal.read(cx).id(), &acp_v2::TerminalId::new("unseen"));
            assert!(!terminal.read(cx).is_process_backed());
            assert!(
                thread
                    .tool_call(&second_id)
                    .expect("second tool")
                    .1
                    .authorization_id()
                    .is_some()
            );
            index
        });
        assert!(matches!(
            first_permission.await,
            RequestPermissionOutcome::Cancelled
        ));
        cx.run_until_parked();
        assert!(updated_entries.borrow().contains(&first_index));
        assert_eq!(
            cx.active_idle_sleep_preventions(),
            0,
            "another permission still needs input"
        );
        thread.update(cx, |thread, cx| {
            thread.cancel_tool_call_authorization(&second_id, cx)
        });
        assert!(matches!(
            second_permission.await,
            RequestPermissionOutcome::Cancelled
        ));
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("backend still running");
        request.await.expect("turn completes");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}

#[gpui::test]
async fn test_failed_permission_replacement_keeps_status_settlement_contract(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for status in [
        acp_v1::ToolCallStatus::InProgress,
        acp_v1::ToolCallStatus::Completed,
    ] {
        let thread = new_test_thread(cx).await;
        let tool_id = acp_v2::ToolCallId::new("replacement");
        let (events, _subscription) = track_permission_events(&thread, cx);
        let (old_id, old_response) = request_test_permission_with_id(&thread, tool_id.clone(), cx);
        let result = thread.update(cx, |thread, cx| {
            thread.request_tool_call_authorization_with_id(
                acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new()
                        .status(status)
                        .title("Must not replace presentation")
                        .content(vec![acp_v1::ToolCallContent::Terminal(
                            acp_v1::Terminal::new("missing"),
                        )]),
                ),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    "new-choice",
                    "New choice",
                    acp_v2::PermissionOptionKind::RejectOnce,
                )]),
                AuthorizationKind::ActionChoice,
                cx,
            )
        });
        assert!(result.is_err());
        thread.read_with(cx, |thread, _| {
            let (_, call) = thread.tool_call(&tool_id).expect("existing tool");
            if status == acp_v1::ToolCallStatus::Completed {
                assert!(thread.permission_request(old_id).is_none());
                assert!(call.authorization_id().is_none());
                assert_eq!(call.status(), ToolCallStatus::Completed);
                assert_eq!(*events.borrow(), [(true, old_id), (false, old_id)]);
            } else {
                let request = thread
                    .permission_request(old_id)
                    .expect("old request remains");
                assert_eq!(
                    request.legacy_kind(),
                    Some(AuthorizationKind::PermissionGrant)
                );
                let options = request.legacy_options().expect("legacy permission options");
                assert!(options.option_for_id(&"allow".into()).is_some());
                assert!(options.option_for_id(&"new-choice".into()).is_none());
                assert_eq!(call.authorization_id(), Some(old_id));
                assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
                assert_eq!(*events.borrow(), [(true, old_id)]);
            }
        });
        thread.update(cx, |thread, cx| {
            thread.cancel_permission_request(old_id, cx)
        });
        assert!(matches!(
            old_response.await,
            RequestPermissionOutcome::Cancelled
        ));
        assert_eq!(*events.borrow(), [(true, old_id), (false, old_id)]);
    }
}

#[gpui::test]
async fn test_permission_response_task_does_not_keep_thread_alive(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (id, response) = request_test_permission_with_id(&thread, "same-tool".into(), cx);
    let released = thread.downgrade();
    drop(thread);
    cx.run_until_parked();
    assert!(released.upgrade().is_none());
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Cancelled
    ));

    let replacement = new_test_thread(cx).await;
    let (new_id, new_response) =
        request_test_permission_with_id(&replacement, "same-tool".into(), cx);
    assert_ne!(id, new_id);
    replacement.update(cx, |thread, cx| {
        thread.cancel_permission_request(id, cx);
        assert!(thread.permission_request(new_id).is_some());
        thread.cancel_permission_request(new_id, cx);
    });
    assert!(matches!(
        new_response.await,
        RequestPermissionOutcome::Cancelled
    ));
}
