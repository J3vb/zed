use super::*;

#[gpui::test]
async fn test_embedded_child_permission_selection_uses_conversation_and_cleans_up(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    cx.update(|_, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });
    let root_view = active_thread(&conversation_view, cx);
    let (root, conversation) = root_view.read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child_session_id = acp_v2::SessionId::new("embedded-permission-child");
    let child_view = conversation_view.update_in(cx, |view, window, cx| {
        let child = create_test_acp_thread(
            Some(root_session_id.clone()),
            child_session_id.0.as_ref(),
            Rc::new(StubAgentConnection::new()),
            view.project.clone(),
            cx,
        );
        conversation.update(cx, |conversation, cx| {
            conversation.register_thread(child.clone(), cx);
        });
        let child_view = view.new_thread_view(child, conversation.clone(), false, None, window, cx);
        view.as_connected_mut()
            .expect("conversation should be connected")
            .threads
            .insert(child_session_id.clone(), child_view.clone());
        child_view
    });
    let child = child_view.read_with(cx, |view, _| view.thread.clone());
    let parent_options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".into()])
        .build_permission_options();
    let (parent_id, parent_response) =
        request_test_tool_authorization_with_options(&root, "unrelated-parent", parent_options, cx);
    root.update(cx, |thread, cx| {
        let mut spawn = acp_v1::ToolCall::new("spawn-child", "Running child")
            .name("spawn_agent")
            .kind(acp_v1::ToolKind::Other)
            .status(acp_v1::ToolCallStatus::InProgress);
        spawn.meta = Some(acp_v1::Meta::from_iter([(
            acp_thread::SUBAGENT_SESSION_INFO_META_KEY.into(),
            serde_json::to_value(acp_thread::SubagentSessionInfo {
                session_id: child_session_id.clone(),
                message_start_index: 0,
                message_end_index: None,
            })
            .expect("subagent session info should serialize"),
        )]));
        thread
            .handle_session_update(acp_v1::SessionUpdate::ToolCall(spawn), cx)
            .expect("running subagent tool should be accepted");
    });
    cx.run_until_parked();
    cx.focus(&root_view);
    cx.dispatch_action(crate::SelectPermissionGranularity {
        tool_call_id: "unrelated-parent".into(),
        request_id: Some(parent_id),
        session_id: Some(root_session_id.0.to_string()),
        index: 0,
    });
    cx.run_until_parked();

    let mut child_request_ids = HashSet::default();
    for with_patterns in [false, true] {
        let command = if with_patterns {
            "cargo test | sort"
        } else {
            "cargo build"
        };
        let options = ToolPermissionContext::new(TerminalTool::NAME, vec![command.into()])
            .build_permission_options();
        let expected_outcome = if with_patterns {
            options
                .build_outcome_for_checked_patterns(&[0], true)
                .expect("the cargo pattern should have an outcome")
        } else {
            let PermissionOptions::Dropdown(choices) = &options else {
                panic!("single-command permission should use the simple dropdown");
            };
            choices
                .first()
                .expect("terminal-wide choice")
                .build_outcome(true)
        };
        for resolution in 0..6 {
            let (request_id, response) = request_test_tool_authorization_with_options(
                &child,
                "reused-child-tool",
                options.clone(),
                cx,
            );
            assert!(child_request_ids.insert(request_id));
            cx.run_until_parked();
            assert!(
                cx.debug_bounds("PERMISSION_BUTTONS-embedded-permission-child-Only this time")
                    .is_some(),
                "the running child card should display a fresh default selection in the root"
            );
            assert_eq!(
                active_thread(&conversation_view, cx),
                root_view,
                "the child controls must remain embedded, not in a standalone child view"
            );
            select_embedded_child_permission(&child_view, with_patterns, cx);
            conversation.read_with(cx, |conversation, _| {
                    let selection = conversation
                        .permission_selections
                        .get(&request_id)
                        .expect("embedded controls must write to the shared owner");
                    if with_patterns {
                        assert!(
                            matches!(selection, thread_view::PermissionSelection::SelectedPatterns(checked) if checked == &[0])
                        );
                    } else {
                        assert_eq!(selection.choice_index(), Some(0));
                    }
                    assert_eq!(conversation.permission_selections.len(), 2);
                });
            let selected_buttons = cx
                .debug_bounds(if with_patterns {
                    "PERMISSION_BUTTONS-embedded-permission-child-Always for selected commands"
                } else {
                    "PERMISSION_BUTTONS-embedded-permission-child-Always for terminal"
                })
                .expect("the embedded card must render the shared selection");

            match resolution % 3 {
                0 => {
                    cx.simulate_click(
                        point(
                            selected_buttons.left() + px(24.0),
                            selected_buttons.center().y,
                        ),
                        gpui::Modifiers::default(),
                    );
                    cx.run_until_parked();
                    let acp_thread::RequestPermissionOutcome::Selected(outcome) = response.await
                    else {
                        panic!("the embedded Allow button should authorize the child request");
                    };
                    assert_eq!(outcome.option_id, expected_outcome.option_id);
                    assert_eq!(outcome.option_kind, expected_outcome.option_kind);
                    match (&outcome.params, &expected_outcome.params) {
                        (None, None) => {}
                        (
                            Some(acp_thread::SelectedPermissionParams::Terminal { patterns }),
                            Some(acp_thread::SelectedPermissionParams::Terminal {
                                patterns: expected,
                            }),
                        ) => assert_eq!(patterns, expected),
                        _ => panic!("the child outcome should contain only the selected patterns"),
                    }
                }
                1 => {
                    child.update(cx, |thread, cx| {
                        thread.cancel_permission_request(request_id, cx);
                    });
                    cx.run_until_parked();
                    assert!(matches!(
                        response.await,
                        acp_thread::RequestPermissionOutcome::Cancelled
                    ));
                }
                _ => {
                    let (successor_id, successor_response) =
                        request_test_tool_authorization_with_options(
                            &child,
                            "reused-child-tool",
                            options.clone(),
                            cx,
                        );
                    assert!(child_request_ids.insert(successor_id));
                    cx.run_until_parked();
                    assert!(matches!(
                        response.await,
                        acp_thread::RequestPermissionOutcome::Cancelled
                    ));
                    conversation.read_with(cx, |conversation, cx| {
                        assert!(!conversation.permission_selections.contains_key(&request_id));
                        assert!(
                            !conversation
                                .permission_selections
                                .contains_key(&successor_id)
                        );
                        assert!(
                            conversation
                                .permission_request(&child_session_id, successor_id, cx)
                                .is_some()
                        );
                        assert_eq!(conversation.permission_selections.len(), 1);
                    });
                    assert!(
                        cx.debug_bounds(
                            "PERMISSION_BUTTONS-embedded-permission-child-Only this time"
                        )
                        .is_some(),
                        "a superseding request must not inherit the previous UUID's selection"
                    );
                    select_embedded_child_permission(&child_view, with_patterns, cx);
                    child.update(cx, |thread, cx| {
                        thread.cancel_permission_request(successor_id, cx);
                    });
                    cx.run_until_parked();
                    assert!(matches!(
                        successor_response.await,
                        acp_thread::RequestPermissionOutcome::Cancelled
                    ));
                }
            }
            cx.run_until_parked();
            conversation.read_with(cx, |conversation, cx| {
                assert_eq!(conversation.permission_selections.len(), 1);
                assert_eq!(
                    conversation
                        .permission_selections
                        .get(&parent_id)
                        .and_then(|selection| selection.choice_index()),
                    Some(0),
                    "child cleanup must leave the unrelated parent's selection intact"
                );
                assert!(
                    conversation
                        .permission_request(&root_session_id, parent_id, cx)
                        .is_some()
                );
                assert!(
                    child_request_ids
                        .iter()
                        .all(|id| !conversation.permission_selections.contains_key(id)),
                    "reused child tool IDs must not accumulate selection entries under old UUIDs"
                );
                assert_eq!(
                    conversation.pending_tool_call_count_for_session(&child_session_id, cx),
                    0
                );
            });
        }
    }
    root.update(cx, |thread, cx| {
        thread.cancel_permission_request(parent_id, cx);
    });
    cx.run_until_parked();
    assert!(matches!(
        parent_response.await,
        acp_thread::RequestPermissionOutcome::Cancelled
    ));
    conversation.read_with(cx, |conversation, _| {
        assert!(conversation.permission_selections.is_empty());
    });
}

#[gpui::test]
async fn test_dropped_permission_waiter_selection_and_cancel_cleanup(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".into()])
        .build_permission_options();

    for cancel in [false, true] {
        let (request_id, response) = thread.update(cx, |thread, cx| {
            thread
                .request_tool_call_authorization_with_id(
                    acp_v1::ToolCall::new("dropped-waiter", "Run cargo build")
                        .kind(acp_v1::ToolKind::Execute)
                        .into(),
                    options.clone(),
                    acp_thread::AuthorizationKind::PermissionGrant,
                    cx,
                )
                .expect("permission request should succeed")
        });
        drop(response);
        cx.run_until_parked();
        conversation_view.update_in(cx, |_, window, cx| {
            window.dispatch_action(
                crate::SelectPermissionGranularity {
                    tool_call_id: "dropped-waiter".into(),
                    request_id: Some(request_id),
                    session_id: Some(session_id.0.to_string()),
                    index: 0,
                }
                .boxed_clone(),
                cx,
            );
        });
        cx.run_until_parked();
        thread_view.read_with(cx, |view, cx| {
            assert_eq!(
                view.conversation
                    .read(cx)
                    .permission_selections
                    .get(&request_id)
                    .and_then(|selection| selection.choice_index()),
                Some(0)
            );
            assert_eq!(
                view.conversation
                    .read(cx)
                    .pending_tool_call_count_for_session(&session_id, cx),
                1
            );
        });

        if cancel {
            thread.update(cx, |thread, cx| {
                thread.cancel_permission_request(request_id, cx)
            });
        } else {
            conversation_view.update_in(cx, |_, window, cx| {
                window.dispatch_action(AllowOnce.boxed_clone(), cx);
            });
        }
        cx.run_until_parked();
        thread_view.read_with(cx, |view, cx| {
            assert!(
                !view
                    .conversation
                    .read(cx)
                    .permission_selections
                    .contains_key(&request_id)
            );
            assert!(
                view.thread
                    .read(cx)
                    .permission_request(request_id)
                    .is_none()
            );
            assert!(
                view.thread
                    .read(cx)
                    .tool_call(&"dropped-waiter".into())
                    .expect("tool call remains")
                    .1
                    .authorization_id()
                    .is_none()
            );
            assert_eq!(
                view.conversation
                    .read(cx)
                    .pending_tool_call_count_for_session(&session_id, cx),
                0
            );
            assert!(
                view.conversation
                    .read(cx)
                    .pending_tool_call(&session_id, cx)
                    .is_none()
            );
        });
    }
}
