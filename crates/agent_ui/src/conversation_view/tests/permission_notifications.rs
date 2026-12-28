use super::*;

#[gpui::test]
async fn test_notification_for_tool_authorization(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("1");
    let tool_call = acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0.clone()), "Label")
        .kind(acp_v1::ToolKind::Edit)
        .content(vec!["hi".into()]);
    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id,
        PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
            "1",
            "Allow",
            acp_v2::PermissionOptionKind::AllowOnce,
        )]),
    )]));

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    cx.deactivate_window();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    assert!(!cx.delivered_system_notifications().is_empty());
}

#[gpui::test]
async fn test_permission_notification_rearms_after_authorization(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("1");
    let tool_call = acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0.clone()), "Label")
        .kind(acp_v1::ToolKind::Edit)
        .content(vec!["hi".into()]);
    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id,
        PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
            "1",
            "Allow",
            acp_v2::PermissionOptionKind::AllowOnce,
        )]),
    )]));
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    cx.deactivate_window();
    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("Run tool", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let request_id = thread.read_with(cx, |thread, _| {
        thread
            .pending_permission_requests()
            .next()
            .expect("tool should require authorization")
            .id
    });
    thread.update(cx, |thread, cx| {
        thread.sync_local_action_state(cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(request_id, cx);
        thread.sync_local_action_state(cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert!(
        !cx.delivered_system_notifications()[0]
            .body
            .contains("Waiting for tool confirmation"),
        "the old permission notification should not suppress completion"
    );
}

#[gpui::test]
async fn test_elicitation_notification_rearms_after_response(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    cx.deactivate_window();
    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("Ask me", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let elicitation_id = thread.update(cx, |thread, cx| {
        let (id, task) = thread
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id.clone()),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .expect("elicitation should be accepted");
        task.detach();
        thread.sync_local_action_state(cx);
        id
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    thread.update(cx, |thread, cx| {
        thread.sync_local_action_state(cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);

    thread.update(cx, |thread, cx| {
        thread.cancel_elicitation(&elicitation_id, cx);
        thread.sync_local_action_state(cx);
    });
    cx.run_until_parked();
    assert!(cx.delivered_system_notifications().is_empty());

    connection.end_turn(session_id, acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
}

#[gpui::test]
async fn test_notification_respects_never_setting(cx: &mut TestAppContext) {
    init_test(cx);

    // Set notify_when_agent_waiting to Never
    cx.update(|cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    // Window is active

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Should NOT show notification because notify_when_agent_waiting is Never
    assert!(
        cx.delivered_system_notifications().is_empty(),
        "Expected no notification when notify_when_agent_waiting is Never"
    );
}

#[gpui::test]
async fn test_notification_closed_when_thread_view_dropped(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    let weak_view = conversation_view.downgrade();

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    cx.deactivate_window();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Verify notification is shown
    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification to be shown"
    );

    // Drop the thread view (simulating navigation to a new thread)
    drop(conversation_view);
    drop(message_editor);
    // Trigger an update to flush effects, which will call release_dropped_entities
    cx.update(|_window, _cx| {});
    cx.run_until_parked();

    // Verify the entity was actually released
    assert!(
        !weak_view.is_upgradable(),
        "Thread view entity should be released after dropping"
    );

    // The notification should be automatically closed via on_release
    assert!(
        cx.delivered_system_notifications().is_empty(),
        "Notification should be closed when thread view is dropped"
    );
}
