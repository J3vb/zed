use super::*;

#[gpui::test]
async fn test_notification_for_stop_event(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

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
async fn test_notification_rearms_on_next_turn_without_viewing_previous(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let message_editor = message_editor(&conversation_view, cx);
    cx.deactivate_window();

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("First", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    connection.end_turn(session_id.clone(), acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    let first_tag = cx.delivered_system_notifications()[0].tag.clone();
    conversation_view.update_in(cx, |view, window, cx| {
        view.show_notification("Duplicate completion", window, cx);
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert!(
        !cx.delivered_system_notifications()[0]
            .body
            .contains("Duplicate completion")
    );

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Second", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    assert!(cx.delivered_system_notifications().is_empty());

    connection.end_turn(session_id, acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(cx.delivered_system_notifications()[0].tag, first_tag);
}

#[gpui::test]
async fn test_reported_action_notification_replaced_by_direct_idle(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new().with_receipt_submissions(true);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    cx.deactivate_window();
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                cx,
            )
            .expect("reported action");
    });
    conversation_view.update_in(cx, |view, window, cx| {
        view.notify_for_action("Waiting for input", window, cx);
    });
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert!(
        cx.delivered_system_notifications()[0]
            .body
            .contains("Waiting for input")
    );

    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::EndTurn),
                ),
                cx,
            )
            .expect("direct idle");
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert!(
        !cx.delivered_system_notifications()[0]
            .body
            .contains("Waiting for input"),
        "completion should replace the unresolved action notification"
    );
}

#[gpui::test]
async fn test_child_request_cleanup_preserves_root_completion_notification(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    cx.deactivate_window();
    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("Finish", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    connection.end_turn(root_session_id.clone(), acp_v1::StopReason::EndTurn);
    cx.run_until_parked();
    let completion = cx.delivered_system_notifications()[0].body.clone();
    assert!(!completion.contains("Waiting for input"));

    let project = conversation_view.read_with(cx, |view, _| view.project.clone());
    let child = cx.update(|_, cx| {
        create_test_acp_thread(
            Some(root_session_id),
            "child",
            Rc::new(connection),
            project,
            cx,
        )
    });
    conversation_view.update_in(cx, |view, window, cx| {
        view.add_subagent_thread_view(child.clone(), window, cx);
    });
    let child_session_id = child.read_with(cx, |thread, _| thread.session_id().clone());
    let elicitation_id = child.update(cx, |thread, cx| {
        let (id, response) = thread
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(child_session_id),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .expect("child request");
        response.detach();
        id
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications()[0].body, completion);

    child.update(cx, |thread, cx| {
        thread.cancel_elicitation(&elicitation_id, cx);
    });
    cx.run_until_parked();
    assert_eq!(cx.delivered_system_notifications().len(), 1);
    assert_eq!(cx.delivered_system_notifications()[0].body, completion);
}

#[gpui::test]
async fn test_no_notification_when_queued_message_will_be_auto_sent(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("first", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    let session_id = conversation_view.read_with(cx, |view, cx| {
        view.active_thread()
            .unwrap()
            .read(cx)
            .thread
            .read(cx)
            .session_id()
            .clone()
    });

    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
    });

    cx.deactivate_window();
    cx.run_until_parked();

    cx.update(|_, cx| {
        connection.send_update(
            session_id.clone(),
            acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                "first response".into(),
            )),
            cx,
        );
        connection.end_turn(session_id, acp_v1::StopReason::EndTurn);
    });

    cx.run_until_parked();

    assert_eq!(
        cx.delivered_system_notifications().len(),
        0,
        "No notification should fire when a queued message will be auto-sent on Stopped"
    );
}

#[gpui::test]
async fn test_notification_for_error(cx: &mut TestAppContext) {
    init_test(cx);

    let server = FakeAcpAgentServer::new();
    let (conversation_view, cx) = setup_conversation_view(server.clone(), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    cx.deactivate_window();
    server.fail_next_prompt();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    assert!(!cx.delivered_system_notifications().is_empty());
}
