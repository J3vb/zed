use super::*;

#[gpui::test]
async fn test_duplicate_tool_call_update_preserves_open_permission_request_until_authorized(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let tool_call_id = acp_v2::ToolCallId::new("toolu_01duplicate");
    let allow_option_id = acp_v2::PermissionOptionId::new("allow");
    let permission_task = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCall::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    "Original title",
                )
                .kind(acp_v1::ToolKind::Execute)
                .status(acp_v1::ToolCallStatus::Pending)
                .content(vec!["original content".into()])
                .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    allow_option_id.clone(),
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .unwrap();

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new(
                        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                        "Updated title",
                    )
                    .kind(acp_v1::ToolKind::Execute)
                    .status(acp_v1::ToolCallStatus::Pending)
                    .content(vec!["updated content".into()]),
                ),
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(tool_call.label.read(cx).source(), "Updated title");
        assert!(matches!(
            tool_call.status(),
            ToolCallStatus::WaitingForConfirmation
        ));
        assert_eq!(tool_call.content().len(), 1);
        assert_eq!(tool_call.content()[0].to_markdown(cx), "updated content");
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new()
                        .status(acp_v1::ToolCallStatus::InProgress)
                        .title("Updated again")
                        .content(vec!["updated again".into()]),
                )),
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(tool_call.label.read(cx).source(), "Updated again");
        assert!(matches!(
            tool_call.status(),
            ToolCallStatus::WaitingForConfirmation
        ));
        assert_eq!(tool_call.content().len(), 1);
        assert_eq!(tool_call.content()[0].to_markdown(cx), "updated again");
    });

    let selected_outcome = SelectedPermissionOutcome::new(
        allow_option_id.clone(),
        acp_v2::PermissionOptionKind::AllowOnce,
    );
    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(tool_call_id.clone(), selected_outcome, cx);
    });

    thread.read_with(cx, |thread, _cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert!(matches!(tool_call.status(), ToolCallStatus::InProgress));
    });

    match permission_task.await {
        RequestPermissionOutcome::Selected(outcome) => {
            assert_eq!(outcome.option_id, allow_option_id);
            assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
        }
        RequestPermissionOutcome::Cancelled | RequestPermissionOutcome::InterruptedByFollowUp => {
            panic!("permission request should remain open after duplicate tool call update")
        }
    }

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new()
                        .status(acp_v1::ToolCallStatus::Completed)
                        .title("Completed")
                        .content(vec!["done".into()]),
                )),
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(tool_call.label.read(cx).source(), "Completed");
        assert!(matches!(tool_call.status(), ToolCallStatus::Completed));
        assert_eq!(tool_call.content().len(), 1);
        assert_eq!(tool_call.content()[0].to_markdown(cx), "done");
    });
}

#[gpui::test]
async fn test_permission_request_tracks_agent_status_until_resolved(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let tool_call_id = acp_v2::ToolCallId::new("toolu_01auto_resolve");
    let permission_task = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCall::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    "Original title",
                )
                .kind(acp_v1::ToolKind::Execute)
                .status(acp_v1::ToolCallStatus::Pending)
                .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    acp_v2::PermissionOptionId::new("allow"),
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .unwrap();

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new().status(acp_v1::ToolCallStatus::InProgress),
                )),
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, _cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(tool_call.status(), ToolCallStatus::WaitingForConfirmation);
        assert_eq!(
            tool_call.permission_status(),
            Some(acp_v2::ToolCallStatus::InProgress)
        );
    });

    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_call_id.clone(),
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });

    thread.read_with(cx, |thread, _cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert!(matches!(tool_call.status(), ToolCallStatus::InProgress));
    });

    match permission_task.await {
        RequestPermissionOutcome::Selected(outcome) => {
            assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("allow"));
            assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
        }
        RequestPermissionOutcome::Cancelled | RequestPermissionOutcome::InterruptedByFollowUp => {
            panic!("resolved permission request should select an outcome")
        }
    }
}

#[gpui::test]
async fn test_permission_request_sets_waiting_status_on_existing_tool_call(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let tool_call_id = acp_v2::ToolCallId::new("toolu_01existing_permission");
    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new(
                        acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                        "Running title",
                    )
                    .kind(acp_v1::ToolKind::Execute)
                    .status(acp_v1::ToolCallStatus::InProgress),
                ),
                cx,
            )
        })
        .unwrap();

    let permission_task = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCall::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    "Needs permission",
                )
                .kind(acp_v1::ToolKind::Execute)
                .status(acp_v1::ToolCallStatus::Pending)
                .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    acp_v2::PermissionOptionId::new("allow"),
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert_eq!(tool_call.label.read(cx).source(), "Needs permission");
        assert_eq!(tool_call.status(), ToolCallStatus::WaitingForConfirmation);
        assert_eq!(
            tool_call.permission_status(),
            Some(acp_v2::ToolCallStatus::InProgress)
        );
    });

    thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            tool_call_id.clone(),
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });

    match permission_task.await {
        RequestPermissionOutcome::Selected(outcome) => {
            assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("allow"));
            assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
        }
        RequestPermissionOutcome::Cancelled | RequestPermissionOutcome::InterruptedByFollowUp => {
            panic!("permission request should resolve after authorization")
        }
    }
}

#[gpui::test]
async fn test_cancel_tool_call_authorization_resolves_permission_request(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let tool_call_id = acp_v2::ToolCallId::new("toolu_01cancelled_permission");
    let permission_task = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization(
                acp_v1::ToolCall::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    "Needs permission",
                )
                .kind(acp_v1::ToolKind::Execute)
                .status(acp_v1::ToolCallStatus::Pending)
                .into(),
                PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                    acp_v2::PermissionOptionId::new("allow"),
                    "Allow",
                    acp_v2::PermissionOptionKind::AllowOnce,
                )]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .unwrap();

    thread.update(cx, |thread, cx| {
        thread.cancel_tool_call_authorization(&tool_call_id, cx);
    });

    thread.read_with(cx, |thread, _cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert!(matches!(tool_call.status(), ToolCallStatus::Canceled));
    });

    match permission_task.await {
        RequestPermissionOutcome::Cancelled => {}
        RequestPermissionOutcome::InterruptedByFollowUp | RequestPermissionOutcome::Selected(_) => {
            panic!("cancelled permission request should not select an outcome")
        }
    }
}
