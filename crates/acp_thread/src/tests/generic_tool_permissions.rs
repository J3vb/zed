use super::*;

#[gpui::test]
async fn test_generic_tool_permissions_patch_tool_but_keep_legacy_authorization(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let tool_id = acp_v2::ToolCallId::new("shared-tool");
    let (legacy_id, legacy_response) =
        request_test_permission_with_id(&thread, tool_id.clone(), cx);
    let (events, _subscription) = track_permission_events(&thread, cx);
    let transcript_events = Rc::new(RefCell::new(0));
    let _transcript_subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let transcript_events = transcript_events.clone();
            move |_, event, _| {
                if matches!(
                    event,
                    AcpThreadEvent::NewEntry
                        | AcpThreadEvent::EntryUpdated(_)
                        | AcpThreadEvent::EntriesRemoved(_)
                ) {
                    *transcript_events.borrow_mut() += 1;
                }
            }
        })
    });
    let request = thread.read_with(cx, |thread, _| {
        test_generic_permission_request(thread, "future-choice").subject(
            acp_v2::RequestPermissionSubject::from(
                acp_v2::ToolCallUpdate::new("shared-tool")
                    .title("Patched label")
                    .content(vec!["Patched tool output".into()]),
            ),
        )
    });
    let (selected_id, selected_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(request.clone(), cx)
            .expect("first generic tool permission")
    });
    let (cancelled_id, cancelled_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(request, cx)
            .expect("second generic tool permission")
    });
    thread.update(cx, |thread, cx| {
        thread.select_permission_option(selected_id, "future-choice".into(), cx);
        thread.cancel_permission_request(cancelled_id, cx);
        let (_, call) = thread.tool_call(&tool_id).expect("legacy tool");
        assert_eq!(call.authorization_id(), Some(legacy_id));
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
        // The subject applies like a `tool_call_update`.
        assert_eq!(call.label.read(cx).source(), "Patched label");
        assert_eq!(call.content().len(), 1);
        assert_eq!(thread.entries().len(), 1);
        assert_eq!(
            thread
                .permission_request_for_tool(&tool_id)
                .expect("legacy link survives")
                .id,
            legacy_id
        );
        assert!(
            thread
                .permission_request(legacy_id)
                .expect("legacy record")
                .generic_request()
                .is_none()
        );
    });
    assert!(*transcript_events.borrow() > 0);
    assert_eq!(
        selected_response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "future-choice"
        ))
    );
    assert_eq!(
        cancelled_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_id.clone(),
            SelectedPermissionOutcome::new("allow".into(), acp_v2::PermissionOptionKind::AllowOnce),
            cx,
        );
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert_eq!(
            thread
                .tool_call(&tool_id)
                .expect("authorized tool")
                .1
                .status(),
            ToolCallStatus::InProgress
        );
    });
    assert!(matches!(
        legacy_response.await,
        RequestPermissionOutcome::Selected(outcome) if outcome.option_id == "allow".into()
    ));
    assert_eq!(
        *events.borrow(),
        [
            (true, selected_id),
            (true, cancelled_id),
            (false, selected_id),
            (false, cancelled_id),
            (false, legacy_id)
        ]
    );
}

#[gpui::test]
async fn test_generic_permission_completion_is_state_owned_not_waiter_owned(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (complete, turn) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    let (events, _subscription) = track_permission_events(&thread, cx);
    let (first_id, first_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(test_generic_permission_request(thread, "first-choice"), cx)
            .expect("first permission")
    });
    let (second_id, second_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(test_generic_permission_request(thread, "second-choice"), cx)
            .expect("second permission")
    });
    drop(first_response);
    drop(second_response);
    cx.run_until_parked();
    assert_eq!(*events.borrow(), [(true, first_id), (true, second_id)]);
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.update(cx, |thread, cx| {
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::RequiresAction
        );
        thread.select_permission_option(first_id, "first-choice".into(), cx);
        assert!(thread.permission_request(first_id).is_none());
        assert!(thread.permission_request(second_id).is_some());
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::RequiresAction
        );
        thread.cancel_permission_request(second_id, cx);
        thread.cancel_permission_request(second_id, cx);
        assert_eq!(thread.pending_permission_requests().count(), 0);
    });
    cx.run_until_parked();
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
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("backend still running");
    turn.await.expect("turn completes");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    let released_thread = new_test_thread(cx).await;
    let (_, response) = released_thread.update(cx, |thread, cx| {
        thread
            .request_permission(
                test_generic_permission_request(thread, "release-choice"),
                cx,
            )
            .expect("permission before release")
    });
    let released = released_thread.downgrade();
    drop(released_thread);
    cx.run_until_parked();
    assert!(released.upgrade().is_none());
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
}

#[gpui::test]
async fn test_generic_permission_validation_has_no_records_events_or_tool_mutations(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (events, _subscription) = track_permission_events(&thread, cx);
    let valid = thread.read_with(cx, |thread, _| {
        test_generic_permission_request(thread, "valid-choice").subject(
            acp_v2::RequestPermissionSubject::from(
                acp_v2::ToolCallUpdate::new("must-not-create")
                    .title("Must not create tool")
                    .status(acp_v2::ToolCallStatus::InProgress),
            ),
        )
    });
    let mut wrong_session = valid.clone();
    wrong_session.session_id = acp_v2::SessionId::new("different-session");
    let mut empty_options = valid.clone();
    empty_options.options.clear();
    let mut duplicate_options = valid.clone();
    duplicate_options
        .options
        .push(acp_v2::PermissionOption::new(
            "valid-choice",
            "Different label, same ID",
            acp_v2::PermissionOptionKind::AllowAlways,
        ));
    for request in [wrong_session, empty_options, duplicate_options] {
        let result = thread.update(cx, |thread, cx| thread.request_permission(request, cx));
        assert!(result.is_err());
        thread.read_with(cx, |thread, _| {
            assert_eq!(thread.pending_permission_requests().count(), 0);
            assert!(thread.entries().is_empty());
            assert!(thread.tool_call(&"must-not-create".into()).is_none());
            assert!(thread.is_idle_for_retention());
        });
        assert!(events.borrow().is_empty());
    }
    let (id, response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(valid.clone(), cx)
            .expect("valid request after rejection")
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .permission_request(id)
                .expect("valid record")
                .generic_request(),
            Some(&valid)
        );
    });
    thread.update(cx, |thread, cx| thread.cancel_permission_request(id, cx));
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    assert_eq!(*events.borrow(), [(true, id), (false, id)]);
}
