use super::*;

#[gpui::test]
async fn test_local_prompt_preserves_keyed_identity_source_and_command_marker(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let id = ClientUserMessageId::new();
    let source = vec!["local prompt".into()];
    thread
        .update(cx, |thread, cx| {
            thread.upsert_local_user_message(id.clone(), vec!["initial".into()], cx)
        })
        .expect("synchronous local insertion");
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("assistant").content(vec!["reply".into()]),
                cx,
            )
            .expect("assistant entry after local message");
    });
    thread
        .update(cx, |thread, cx| {
            thread.upsert_local_user_message(ClientUserMessageId::new(), Vec::new(), cx)
        })
        .expect("empty command marker");
    thread
        .update(cx, |thread, cx| {
            thread.upsert_local_user_message(id.clone(), source.clone(), cx)
        })
        .expect("replace exact keyed local message");
    let submission = thread.update(cx, |thread, cx| {
        thread.submit_receipt(
            source.clone(),
            Task::ready(Ok(acp_v2::PromptResponse::new(id.message_id()))),
            cx,
        )
    });
    let submission_id = submission.id;
    assert!(matches!(
        submission.await.expect("receipt"),
        Some(SubmissionResponse::Accepted(_))
    ));
    thread.read_with(cx, |thread, _| {
        let [
            AgentThreadEntry::UserMessage(message),
            AgentThreadEntry::AssistantMessage(_),
            AgentThreadEntry::UserMessage(marker),
        ] = thread.entries()
        else {
            panic!("replacement must preserve entry order");
        };
        assert_eq!(message.identity, MessageIdentity::Keyed(id.message_id()));
        assert_eq!(message.client_id.as_ref(), Some(&id));
        assert!(!message.is_optimistic);
        assert_eq!(message.content.source_blocks(), source.as_slice());
        assert!(marker.content.source_blocks().is_empty());
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
        assert!(matches!(
            thread
                .submission(submission_id)
                .expect("local receipt")
                .state,
            SubmissionState::Accepted { echoed: true, .. }
        ));
    });
}

#[gpui::test]
async fn test_local_execution_error_preserves_type_and_reports_one_stop(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let stops = Rc::new(RefCell::new(Vec::new()));
    let errors = Rc::new(RefCell::new(0));
    let _subscription = cx.update(|cx| {
        let stops = stops.clone();
        let errors = errors.clone();
        cx.subscribe(&thread, move |thread, event, cx| match event {
            AcpThreadEvent::Stopped { stop_reason, .. } => {
                assert!(thread.read(cx).local_execution_error().is_some());
                stops.borrow_mut().push(stop_reason.clone());
            }
            AcpThreadEvent::Error => *errors.borrow_mut() += 1,
            _ => {}
        })
    });
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("local running");
    });
    let permission = request_test_permission(&thread, "pending-local-tool".into(), cx);
    let (_, elicitation) = request_test_form_elicitation(&thread, cx);
    let (_, generic_permission) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(test_generic_permission_request(thread, "generic"), cx)
            .expect("generic permission before local failure")
    });
    let original_error = Arc::new(anyhow!(MaxOutputTokensError));
    thread.update(cx, |thread, cx| {
        thread.finish_local_turn(
            acp_v2::StopReason::Error(acp_v2::ErrorStopReason::new()),
            cx,
        )
    });
    assert!(stops.borrow().is_empty());
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
    assert_eq!(elicitation.await.action, acp_v2::ElicitationAction::Cancel);
    assert_eq!(
        generic_permission.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    thread.update(cx, |thread, cx| {
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
        thread
            .report_local_execution_error(original_error.clone(), cx)
            .expect("local execution error");
        let retained = thread
            .local_execution_error()
            .expect("retained typed error");
        assert!(Arc::ptr_eq(retained, &original_error));
        assert!(retained.downcast_ref::<MaxOutputTokensError>().is_some());
        assert!(thread.had_error());
    });
    cx.run_until_parked();
    {
        let stops = stops.borrow();
        let [Some(acp_v2::StopReason::Error(reason))] = stops.as_slice() else {
            panic!("one error stop expected");
        };
        let error = reason.error.as_ref().expect("meaningful SDK error");
        assert_eq!(error.code, acp_v2::ErrorCode::InternalError);
        assert_eq!(error.message, original_error.to_string());
    }
    let sdk_error = acp_v2::Error::auth_required().data(json!({"provider": "typed"}));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("next generation");
        assert!(thread.local_execution_error().is_none());
        assert!(!thread.had_error());
        thread
            .report_local_execution_error(Arc::new(anyhow!(sdk_error.clone())), cx)
            .expect("SDK execution error");
    });
    cx.run_until_parked();
    let stops = stops.borrow();
    assert_eq!(stops.len(), 2);
    let Some(Some(acp_v2::StopReason::Error(reason))) = stops.last() else {
        panic!("SDK error stop");
    };
    assert_eq!(reason.error.as_deref(), Some(&sdk_error));
    assert_eq!(*errors.borrow(), 0);
}

#[gpui::test]
async fn test_local_actions_require_explicit_sync_and_settle_follow_up(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("local running");
    });
    let (_, generic_response) = thread
        .update(cx, |thread, cx| {
            thread.request_permission(test_generic_permission_request(thread, "choice"), cx)
        })
        .expect("generic pending owner");
    let local_response = request_test_permission(&thread, "local-tool".into(), cx);
    let (_, elicitation_response) = request_test_form_elicitation(&thread, cx);
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
        thread.sync_local_action_state(cx);
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::RequiresAction
        );
        thread.cancel_local_actions(RequestPermissionOutcome::InterruptedByFollowUp, cx);
        thread.sync_local_action_state(cx);
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert_eq!(
            thread
                .tool_call(&"local-tool".into())
                .expect("local tool")
                .1
                .status(),
            ToolCallStatus::Canceled
        );
    });
    assert_eq!(
        generic_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    assert!(matches!(
        local_response.await,
        RequestPermissionOutcome::InterruptedByFollowUp
    ));
    assert_eq!(
        elicitation_response.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("driver reports idle");
        thread.sync_local_action_state(cx);
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
    });
}

#[gpui::test]
async fn test_local_refusal_reports_one_stop(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let events = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let events = events.clone();
            move |_, event, _| match event {
                AcpThreadEvent::Refusal => events.borrow_mut().push("legacy refusal"),
                AcpThreadEvent::Stopped {
                    stop_reason: Some(acp_v2::StopReason::Refusal),
                    ..
                } => events.borrow_mut().push("stopped"),
                _ => {}
            }
        })
    });
    thread.update(cx, |thread, cx| {
        thread
            .upsert_local_user_message(ClientUserMessageId::new(), vec!["prompt".into()], cx)
            .expect("accepted local message");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running");
        thread.finish_local_turn(acp_v2::StopReason::Refusal, cx)
    });
    assert!(events.borrow().is_empty());
    thread.update(cx, |thread, cx| {
        assert!(thread.entries().is_empty());
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
                ),
                cx,
            )
            .expect("reported refusal");
    });
    cx.run_until_parked();
    assert_eq!(*events.borrow(), ["stopped"]);
}
