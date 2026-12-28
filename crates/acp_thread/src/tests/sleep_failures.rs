use super::*;

#[gpui::test]
async fn test_failed_tool_update_resumes_sleep_prevention(cx: &mut TestAppContext) {
    assert_failed_tool_update_resumes_sleep_prevention(false, cx).await;
}

#[gpui::test]
async fn test_failed_tool_upsert_resumes_sleep_prevention(cx: &mut TestAppContext) {
    assert_failed_tool_update_resumes_sleep_prevention(true, cx).await;
}

async fn assert_failed_tool_update_resumes_sleep_prevention(upsert: bool, cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    let tool_call_id = acp_v2::ToolCallId::new("permission");
    let (permission_id, permission) =
        request_test_permission_with_id(&thread, tool_call_id.clone(), cx);
    cx.run_until_parked();
    assert!(thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    thread.update(cx, |thread, cx| {
        let update = acp_v1::ToolCallUpdate::new(
            acp_v1::ToolCallId::new(tool_call_id.0.clone()),
            acp_v1::ToolCallUpdateFields::new()
                .status(acp_v1::ToolCallStatus::Completed)
                .content(vec![acp_v1::ToolCallContent::Terminal(
                    acp_v1::Terminal::new(acp_v1::TerminalId::new("unknown-terminal")),
                )]),
        );
        if upsert {
            assert!(
                thread
                    .upsert_tool_call_inner(update, Some(ToolCallStatus::Completed), cx)
                    .is_err()
            );
        } else {
            assert_eq!(
                thread
                    .update_tool_call(update, cx)
                    .map_err(|error| error.to_string()),
                Err(String::from(
                    "Terminal with id `unknown-terminal` not found"
                ))
            );
        }
        assert_eq!(
            thread
                .tool_call(&tool_call_id)
                .expect("tool call should remain present")
                .1
                .permission_status(),
            Some(acp_v2::ToolCallStatus::Completed)
        );
        assert!(!thread.is_waiting_for_confirmation());
        assert!(thread.permission_request(permission_id).is_none());
        assert!(thread.permission_request_for_tool(&tool_call_id).is_none());
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert!(
            thread
                .tool_call(&tool_call_id)
                .expect("terminal tool")
                .1
                .authorization_id()
                .is_none()
        );
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.status(), ThreadStatus::Generating);
        assert_eq!(thread.running_turn.as_ref().map(|turn| turn.id), Some(1));
        assert!(!thread.had_error());
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Active { .. }
        ));
    });

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("backend should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}
