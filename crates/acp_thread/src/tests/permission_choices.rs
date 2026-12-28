use super::*;

#[gpui::test]
async fn test_permission_selection_validates_offered_id_and_derives_kind(cx: &mut TestAppContext) {
    init_test(cx);
    for (kind, option_id, offered_kind, spoofed_kind, expected) in [
        (
            AuthorizationKind::PermissionGrant,
            "allow",
            acp_v2::PermissionOptionKind::AllowOnce,
            acp_v2::PermissionOptionKind::RejectOnce,
            ToolCallStatus::InProgress,
        ),
        (
            AuthorizationKind::PermissionGrant,
            "reject",
            acp_v2::PermissionOptionKind::RejectOnce,
            acp_v2::PermissionOptionKind::AllowOnce,
            ToolCallStatus::Rejected,
        ),
        (
            AuthorizationKind::ActionChoice,
            "reject",
            acp_v2::PermissionOptionKind::RejectOnce,
            acp_v2::PermissionOptionKind::AllowOnce,
            ToolCallStatus::InProgress,
        ),
    ] {
        let allow = acp_v2::PermissionOption::new(
            "allow",
            "Allow",
            acp_v2::PermissionOptionKind::AllowOnce,
        );
        let reject = acp_v2::PermissionOption::new(
            "reject",
            "Reject",
            acp_v2::PermissionOptionKind::RejectOnce,
        );
        let choice = PermissionOptionChoice {
            allow: allow.clone(),
            deny: reject.clone(),
            sub_patterns: vec!["^cargo build$".into()],
        };
        for options in [
            PermissionOptions::Flat(vec![allow, reject]),
            PermissionOptions::Dropdown(vec![choice.clone()]),
            PermissionOptions::DropdownWithPatterns {
                choices: vec![choice],
                patterns: vec![
                    PermissionPattern {
                        pattern: "^cargo build$".into(),
                        display_name: "cargo build".into(),
                    },
                    PermissionPattern {
                        pattern: "^git status$".into(),
                        display_name: "git status".into(),
                    },
                ],
                tool_name: "test".into(),
            },
        ] {
            let (mut selected_outcome, expected_patterns) = match &options {
                PermissionOptions::Flat(_) => (
                    SelectedPermissionOutcome::new(option_id.into(), offered_kind.clone()),
                    None,
                ),
                PermissionOptions::Dropdown(choices) => (
                    choices
                        .first()
                        .expect("choice")
                        .build_outcome(option_id == "allow"),
                    Some(vec!["^cargo build$".to_owned()]),
                ),
                PermissionOptions::DropdownWithPatterns { .. } => (
                    options
                        .build_outcome_for_checked_patterns(&[1], option_id == "allow")
                        .expect("checked pattern"),
                    Some(vec!["^git status$".to_owned()]),
                ),
            };
            selected_outcome.option_kind = spoofed_kind.clone();
            let thread = new_test_thread(cx).await;
            let (events, _subscription) = track_permission_events(&thread, cx);
            let tool_id = acp_v2::ToolCallId::new("choice");
            let (request_id, response) = thread.update(cx, |thread, cx| {
                thread
                    .request_tool_call_authorization_with_id(
                        acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_id.0.clone()), "Choose")
                            .into(),
                        options,
                        kind,
                        cx,
                    )
                    .expect("permission request")
            });
            thread.update(cx, |thread, cx| {
                thread.authorize_permission_request(
                    request_id,
                    SelectedPermissionOutcome::new("not-offered".into(), spoofed_kind.clone()),
                    cx,
                );
                let request = thread
                    .permission_request(request_id)
                    .expect("invalid choice stays pending");
                assert_eq!(request.legacy_kind(), Some(kind));
                assert_eq!(request.legacy_tool_call_id(), Some(&tool_id));
                assert_eq!(thread.pending_permission_requests().count(), 1);
                let (_, call) = thread.tool_call(&tool_id).expect("waiting tool");
                assert_eq!(call.authorization_id(), Some(request_id));
                assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
            });
            assert_eq!(*events.borrow(), [(true, request_id)]);
            thread.update(cx, |thread, cx| {
                thread.authorize_permission_request(request_id, selected_outcome, cx);
                assert!(thread.permission_request(request_id).is_none());
                assert!(thread.permission_request_for_tool(&tool_id).is_none());
                assert_eq!(thread.pending_permission_requests().count(), 0);
                let (_, call) = thread.tool_call(&tool_id).expect("selected tool");
                assert!(call.authorization_id().is_none());
                assert_eq!(call.status(), expected);
            });
            assert_eq!(*events.borrow(), [(true, request_id), (false, request_id)]);
            let RequestPermissionOutcome::Selected(outcome) = response.await else {
                panic!("expected selected permission");
            };
            assert_eq!(outcome.option_id, option_id.into());
            assert_eq!(outcome.option_kind, offered_kind);
            match (outcome.params, expected_patterns) {
                (Some(SelectedPermissionParams::Terminal { patterns }), Some(expected)) => {
                    assert_eq!(patterns, expected);
                }
                (None, None) => {}
                _ => panic!("native permission parameters were not preserved"),
            }
        }
    }
}

#[gpui::test]
async fn test_unknown_permission_kind_keeps_authorization_pending(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let tool_call_id = acp_v2::ToolCallId::new("unknown-permission-kind");
    let option_id = acp_v2::PermissionOptionId::new("future-choice");
    let option_kind = acp_v2::PermissionOptionKind::Other("_future_choice".into());
    let (request_id, mut response) = thread.update(cx, |thread, cx| {
        thread
            .request_tool_call_authorization_with_id(
                acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0.clone()), "Choose")
                    .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    option_id.clone(),
                    "Future choice",
                    option_kind.clone(),
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
            .expect("permission request")
    });
    thread.update(cx, |thread, cx| {
        thread.authorize_permission_request(
            request_id,
            SelectedPermissionOutcome::new(
                option_id.clone(),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
        let request = thread
            .permission_request(request_id)
            .expect("unknown choice stays pending");
        let option = request
            .legacy_options()
            .and_then(|options| options.option_for_id(&option_id))
            .expect("offered option");
        assert_eq!(option.kind, option_kind);
        assert!(Arc::ptr_eq(&option.option_id.0, &option_id.0));
        let (_, call) = thread.tool_call(&tool_call_id).expect("waiting tool");
        assert_eq!(call.authorization_id(), Some(request_id));
        assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
    });
    assert!((&mut response).now_or_never().is_none());
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(request_id, cx);
    });
    assert!(matches!(
        response.await,
        RequestPermissionOutcome::Cancelled
    ));
}

#[gpui::test]
async fn test_entry_removal_cleans_permission_records_without_reusing_identity(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for refuse_prompt in [false, true] {
        let thread = new_test_thread(cx).await;
        thread.update(cx, |thread, cx| {
            thread.push_user_content_block(None, "retained".into(), cx);
        });
        let refusal_turn = refuse_prompt.then(|| start_test_turn(&thread, cx));
        let retained_tool = acp_v2::ToolCallId::new("retained");
        let (retained_id, retained_response) =
            request_test_permission_with_id(&thread, retained_tool.clone(), cx);
        let client_id = ClientUserMessageId::new();
        thread.update(cx, |thread, cx| {
            thread.push_user_content_block(Some(client_id.clone()), "remove me".into(), cx);
        });
        let removed_tool = acp_v2::ToolCallId::new("reused");
        let (removed_id, removed_response) =
            request_test_permission_with_id(&thread, removed_tool.clone(), cx);
        if let Some((complete, turn)) = refusal_turn {
            complete
                .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::Refusal)))
                .expect("turn should still be running");
            turn.await.expect("refusal should complete");
        } else {
            thread
                .update(cx, |thread, cx| thread.rewind(client_id, cx))
                .await
                .expect("rewind should complete");
        }
        assert!(matches!(
            removed_response.await,
            RequestPermissionOutcome::Cancelled
        ));
        thread.read_with(cx, |thread, _| {
            assert!(thread.tool_call(&removed_tool).is_none());
            assert!(thread.permission_request(removed_id).is_none());
            assert!(thread.permission_request_for_tool(&removed_tool).is_none());
            assert_eq!(
                thread
                    .pending_permission_requests()
                    .map(|request| request.id)
                    .collect::<Vec<_>>(),
                [retained_id]
            );
            assert_eq!(
                thread
                    .tool_call(&retained_tool)
                    .expect("retained tool")
                    .1
                    .authorization_id(),
                Some(retained_id)
            );
        });
        let (reopened_id, reopened_response) =
            request_test_permission_with_id(&thread, removed_tool.clone(), cx);
        assert_ne!(reopened_id, removed_id);
        assert_ne!(reopened_id, retained_id);
        thread.update(cx, |thread, cx| {
            thread.cancel_permission_request(removed_id, cx);
            thread.authorize_permission_request(
                removed_id,
                SelectedPermissionOutcome::new(
                    "reject".into(),
                    acp_v2::PermissionOptionKind::RejectOnce,
                ),
                cx,
            );
            let (_, call) = thread.tool_call(&removed_tool).expect("reopened tool");
            assert_eq!(call.authorization_id(), Some(reopened_id));
            assert_eq!(call.status(), ToolCallStatus::WaitingForConfirmation);
            assert_eq!(
                thread
                    .pending_permission_requests()
                    .map(|request| request.id)
                    .collect::<Vec<_>>(),
                [retained_id, reopened_id]
            );
            thread.cancel_permission_request(retained_id, cx);
            thread.cancel_permission_request(reopened_id, cx);
            assert!(thread.permission_request(retained_id).is_none());
            assert!(thread.permission_request(reopened_id).is_none());
            assert_eq!(thread.pending_permission_requests().count(), 0);
            for tool_id in [&retained_tool, &removed_tool] {
                let (_, call) = thread.tool_call(tool_id).expect("cancelled tool");
                assert!(call.authorization_id().is_none());
                assert!(thread.permission_request_for_tool(tool_id).is_none());
            }
        });
        assert!(matches!(
            retained_response.await,
            RequestPermissionOutcome::Cancelled
        ));
        assert!(matches!(
            reopened_response.await,
            RequestPermissionOutcome::Cancelled
        ));
    }
}
