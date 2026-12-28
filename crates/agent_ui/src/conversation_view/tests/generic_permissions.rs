use super::*;

#[gpui::test]
async fn test_generic_permission_clicks_target_records_and_ignore_stale_cards(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let request = generic_permission_prompt(
        &thread,
        Some(serde_json::json!({
            "type": "command", "command": "echo identical", "cwd": "/tmp"
        })),
        cx,
    )
    .description(None);
    let (first_id, first_response) = request_test_generic_permission(&thread, request.clone(), cx);
    let (second_id, second_response) =
        request_test_generic_permission(&thread, request.clone(), cx);
    cx.run_until_parked();
    let first_selector: &'static str =
        Box::leak(format!("generic-permission-option-{first_id:?}-once").into_boxed_str());
    let second_selector: &'static str =
        Box::leak(format!("generic-permission-option-{second_id:?}-once").into_boxed_str());
    let first = cx
        .debug_bounds(first_selector)
        .expect("first same-subject request");
    let second = cx
        .debug_bounds(second_selector)
        .expect("second same-subject request");
    assert!(first.top() < second.top());
    click_generic_permission(second_id, Some("custom"), cx);
    let acp_v2::RequestPermissionOutcome::Selected(outcome) = second_response.await else {
        panic!("explicit unknown-kind option must return a selection");
    };
    assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("custom"));
    assert!(thread.read_with(cx, |thread, _| {
        thread.permission_request(first_id).is_some()
    }));
    click_generic_permission(first_id, Some("once"), cx);
    let acp_v2::RequestPermissionOutcome::Selected(outcome) = first_response.await else {
        panic!("explicit known-kind option must return a selection");
    };
    assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("once"));

    let (third_id, third_response) = request_test_generic_permission(&thread, request.clone(), cx);
    // Keep a resolved request snapshot rendered so stale controls cannot
    // target a successor with the same subject or offered option IDs.
    let original_root = cx.update(|window, _| {
        window
            .root::<MultiWorkspace>()
            .flatten()
            .expect("workspace root")
    });
    cx.replace_root_view(|_, _| CapturedGenericPermissionCards {
        thread_view: thread_view.clone(),
        requests: vec![(second_id, request.clone()), (third_id, request)],
    });
    cx.run_until_parked();
    click_generic_permission(second_id, Some("once"), cx);
    click_generic_permission(second_id, None, cx);
    thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(third_id).is_some());
        assert!(thread.entries().is_empty());
    });
    click_generic_permission(third_id, None, cx);
    assert_eq!(
        third_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    drop(original_root);
}

#[gpui::test]
async fn test_legacy_permission_shortcuts_do_not_skip_generic_requests(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let (thread, conversation) = thread_view.read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let request = generic_permission_prompt(&thread, None, cx);
    let (generic_id, generic_response) = request_test_generic_permission(&thread, request, cx);
    let options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".into()])
        .build_permission_options();
    let (legacy_id, legacy_response) =
        request_test_tool_authorization_with_options(&thread, "legacy", options, cx);
    cx.run_until_parked();
    cx.focus(&thread_view);
    cx.dispatch_action(crate::AllowOnce);
    cx.dispatch_action(crate::AllowAlways);
    cx.dispatch_action(crate::RejectOnce);
    cx.dispatch_action(crate::SelectPermissionGranularity {
        tool_call_id: "".into(),
        request_id: Some(generic_id),
        session_id: Some(session_id.0.to_string()),
        index: 0,
    });
    cx.dispatch_action(crate::ToggleCommandPattern {
        tool_call_id: "".into(),
        request_id: Some(generic_id),
        session_id: Some(session_id.0.to_string()),
        pattern_index: 0,
    });
    conversation.update(cx, |conversation, cx| {
        conversation.set_permission_choice(&session_id, generic_id, 0, cx);
        conversation.toggle_permission_pattern(&session_id, generic_id, 0, cx);
    });
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(generic_id).is_some());
        assert!(thread.permission_request(legacy_id).is_some());
    });
    conversation.read_with(cx, |conversation, _| {
        assert!(!conversation.permission_selections.contains_key(&generic_id));
    });
    conversation.read_with(cx, |conversation, cx| {
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&session_id, cx),
            1
        );
    });
    let legacy_selector: &'static str =
        Box::leak(format!("PERMISSION_BUTTONS-{session_id}-Only this time").into_boxed_str());
    assert!(cx.debug_bounds(legacy_selector).is_some());
    click_generic_permission(generic_id, None, cx);
    assert_eq!(
        generic_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    cx.focus(&thread_view);
    cx.dispatch_action(crate::AllowOnce);
    cx.run_until_parked();
    assert!(matches!(
        legacy_response.await,
        acp_thread::RequestPermissionOutcome::Selected(_)
    ));
}

#[gpui::test]
async fn test_generic_subagent_permissions_are_visible_and_session_scoped(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root_view = active_thread(&conversation_view, cx);
    let (root, conversation) = root_view.read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child_session_id = acp_v2::SessionId::new("generic-child");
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
            .expect("connected")
            .threads
            .insert(child_session_id.clone(), child_view.clone());
        child_view
    });
    let child = child_view.read_with(cx, |view, _| view.thread.clone());
    let root_request = generic_permission_prompt(&root, None, cx).description(None);
    let child_request = generic_permission_prompt(&child, None, cx).description(None);
    let (root_id, root_response) = request_test_generic_permission(&root, root_request, cx);
    let (child_id, child_response) =
        request_test_generic_permission(&child, child_request.clone(), cx);
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("generic-permission-source-generic-child")
            .is_some()
    );
    root.read_with(cx, |thread, _| assert!(thread.entries().is_empty()));
    click_generic_permission(child_id, Some("custom"), cx);
    let acp_v2::RequestPermissionOutcome::Selected(outcome) = child_response.await else {
        panic!("root must render functional child controls without a spawning tool anchor");
    };
    assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("custom"));
    assert!(root.read_with(cx, |thread, _| thread.permission_request(root_id).is_some()));

    upsert_permission_test_tool(&root, "shared-permission-tool", cx);
    upsert_permission_test_tool(&child, "shared-permission-tool", cx);
    let child_request = generic_permission_prompt(
        &child,
        Some(serde_json::json!({
            "type": "tool_call", "toolCall": {"toolCallId": "shared-permission-tool"}
        })),
        cx,
    )
    .description(None);
    let (child_id, child_response) = request_test_generic_permission(&child, child_request, cx);
    root.update(cx, |thread, cx| {
        let spawn = acp_v1::ToolCall::new("spawn-child", "Running child")
            .name("spawn_agent")
            .status(acp_v1::ToolCallStatus::InProgress)
            .meta(acp_v1::Meta::from_iter([(
                acp_thread::SUBAGENT_SESSION_INFO_META_KEY.into(),
                serde_json::to_value(acp_thread::SubagentSessionInfo {
                    session_id: child_session_id.clone(),
                    message_start_index: 0,
                    message_end_index: None,
                })
                .expect("subagent session context"),
            )]));
        thread.upsert_tool_call(spawn, cx).expect("spawning tool");
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("generic-permission-source-generic-child")
            .is_some()
    );
    conversation.read_with(cx, |conversation, cx| {
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&child_session_id, cx),
            0
        );
        assert!(conversation.subagents_awaiting_permission(cx).is_empty());
    });
    conversation_view.update_in(cx, |view, window, cx| {
        view.navigate_to_thread(child_session_id, window, cx);
    });
    cx.run_until_parked();
    let root_selector: &'static str =
        Box::leak(format!("generic-permission-cancel-{root_id:?}").into_boxed_str());
    assert!(cx.debug_bounds(root_selector).is_none());
    assert!(cx.debug_bounds("standalone-generic-permissions").is_none());
    let child_card = cx
        .debug_bounds("tool-call-shared-permission-tool-standalone")
        .expect("child tool card");
    let child_selector =
        Box::leak(format!("generic-permission-cancel-{child_id:?}").into_boxed_str());
    let child_control = cx.debug_bounds(child_selector).expect("child control");
    assert!(
        child_control.top() >= child_card.top() && child_control.bottom() <= child_card.bottom()
    );
    click_generic_permission(child_id, None, cx);
    assert_eq!(
        child_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    assert!(root.read_with(cx, |thread, _| thread.permission_request(root_id).is_some()));
    conversation_view.update_in(cx, |view, window, cx| {
        view.navigate_to_thread(root_session_id, window, cx);
    });
    cx.run_until_parked();
    click_generic_permission(root_id, None, cx);
    assert_eq!(
        root_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
}

#[gpui::test]
async fn test_generic_permissions_pending_before_registration_render_without_another_event(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root_view = active_thread(&conversation_view, cx);
    let (root, conversation) = root_view.read_with(cx, |view, _| {
        (view.thread.clone(), view.conversation.clone())
    });
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let project = conversation_view.read_with(cx, |view, _| view.project.clone());
    cx.run_until_parked();

    for queued_event in [false, true] {
        let child_session_id = acp_v2::SessionId::new(if queued_event {
            "queued-generic-child"
        } else {
            "late-generic-child"
        });
        let child = cx.update(|_, cx| {
            create_test_acp_thread(
                Some(root_session_id.clone()),
                child_session_id.0.as_ref(),
                Rc::new(StubAgentConnection::new()),
                project.clone(),
                cx,
            )
        });
        let request = generic_permission_prompt(&child, None, cx).description(None);
        let (request_id, response) = if queued_event {
            cx.update(|_, cx| {
                let pending = child.update(cx, |thread, cx| {
                    thread
                        .request_permission(request, cx)
                        .expect("queued request")
                });
                conversation.update(cx, |conversation, cx| {
                    conversation.register_thread(child.clone(), cx);
                });
                pending
            })
        } else {
            let pending = request_test_generic_permission(&child, request, cx);
            cx.run_until_parked();
            conversation.update(cx, |conversation, cx| {
                conversation.register_thread(child.clone(), cx);
            });
            pending
        };
        conversation.read_with(cx, |conversation, _| {
            assert_eq!(
                conversation.permission_requests.get(&child_session_id),
                Some(&vec![request_id])
            );
        });
        cx.run_until_parked();
        let selector: &'static str =
            Box::leak(format!("generic-permission-cancel-{request_id:?}").into_boxed_str());
        assert!(
            cx.debug_bounds(selector).is_some(),
            "hydrated requests must render without focus, navigation, or another thread event"
        );
        conversation.read_with(cx, |conversation, _| {
            assert_eq!(
                conversation.permission_requests.get(&child_session_id),
                Some(&vec![request_id]),
                "queued request events must not duplicate hydrated state"
            );
        });
        click_generic_permission(request_id, Some("custom"), cx);
        assert_eq!(
            response.await,
            acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
                "custom"
            ))
        );
        assert!(cx.debug_bounds(selector).is_none());
        child.read_with(cx, |thread, _| {
            assert!(thread.entries().is_empty());
            assert_eq!(thread.pending_permission_requests().count(), 0);
        });
        let request = generic_permission_prompt(&child, None, cx).description(None);
        let (later_id, later_response) = request_test_generic_permission(&child, request, cx);
        cx.run_until_parked();
        click_generic_permission(later_id, None, cx);
        assert_eq!(
            later_response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
    }
    root.read_with(cx, |thread, _| assert!(thread.entries().is_empty()));
}
