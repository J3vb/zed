use super::*;

pub(super) fn create_test_acp_subagent(
    parent_session_id: acp_v2::SessionId,
    session_id: &str,
    connection: Rc<dyn AgentConnection>,
    project: Entity<Project>,
    cx: &mut App,
) -> Entity<AcpThread> {
    let action_log = cx.new(|_| ActionLog::new(project.clone()));
    cx.new(|cx| {
        AcpThread::new(
            Some(parent_session_id),
            None,
            None,
            connection,
            project,
            action_log,
            acp_v2::SessionId::new(session_id),
            watch::Receiver::constant(acp_v2::PromptCapabilities::new()),
            cx,
        )
        .agent_owned()
    })
}

#[gpui::test]
async fn test_subagent_label_prefers_the_acp_parents_title(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let (native_child, acp_child) = cx.update(|cx| {
        let parent = acp_v2::SessionId::new("parent");
        (
            create_test_acp_thread(
                Some(parent.clone()),
                "native-child",
                connection.clone(),
                project.clone(),
                cx,
            ),
            create_test_acp_subagent(parent, "acp-child", connection, project, cx),
        )
    });
    let label = |thread: &Entity<AcpThread>, cx: &mut TestAppContext| {
        thread.read_with(cx, |thread, _| thread_view::subagent_label(thread))
    };
    assert_eq!(label(&native_child, cx), "Subagent");

    for thread in [&native_child, &acp_child] {
        thread.update(cx, |thread, cx| {
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().title("Own title"), cx)
        });
    }
    assert_eq!(label(&native_child, cx), "Own title");
    assert_eq!(label(&acp_child, cx), "Own title");

    acp_child.update(cx, |thread, cx| {
        thread
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("acp-child").title("Parent title"),
                cx,
            )
            .expect("ACP subagent")
    });
    assert_eq!(label(&acp_child, cx), "Parent title");
}

#[gpui::test]
async fn test_session_message_participant_opens_its_session(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_subagent(
            root_session_id.clone(),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").title("Investigator"),
                cx,
            )
            .expect("ACP subagent")
    });
    // Each ACP notification is applied in its own update, as here.
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    // The subagent's own view of its reply sits between entries that overflow the view.
    let long_text = vec!["Working on it"; 40].join("\n\n");
    for message_id in ["work-1", "work-2", "work-3", "reply", "work-4", "work-5"] {
        child
            .update(cx, |child, cx| {
                if message_id == "reply" {
                    child.upsert_session_message(
                        acp_v2::SessionMessage::new("reply")
                            .sender_session_id(acp_v2::SessionId::new("child"))
                            .recipient_session_id(root_session_id.clone())
                            .content(vec!["Found it".into()]),
                        cx,
                    )
                } else {
                    child.upsert_user_message(
                        acp_v2::UserMessage::new(message_id)
                            .content(vec![long_text.as_str().into()]),
                        cx,
                    )
                }
            })
            .expect("subagent entry");
    }
    // An outgoing message to a subagent is its card, so this test uses its reply.
    root.update(cx, |root, cx| {
        root.upsert_session_message(
            acp_v2::SessionMessage::new("from-child")
                .sender_session_id(acp_v2::SessionId::new("child"))
                .recipient_session_id(root_session_id.clone())
                .sender_message_id(acp_v2::MessageId::new("reply"))
                .content(vec!["Found it".into()]),
            cx,
        )
    })
    .expect("incoming message");
    root.update(cx, |root, cx| {
        root.upsert_session_message(
            acp_v2::SessionMessage::new("from-unknown")
                .sender_session_id(acp_v2::SessionId::new("unknown"))
                .recipient_session_id(root_session_id.clone())
                .content(vec!["Hello".into()]),
            cx,
        )
    })
    .expect("incoming message");
    cx.run_until_parked();

    active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
        for (session_id, expected) in [
            ("child", Some("Investigator")),
            (root_session_id.0.as_ref(), Some("Main Agent")),
            ("unknown", None),
        ] {
            assert_eq!(
                view.session_participant_label(&acp_v2::SessionId::new(session_id), cx),
                expected.map(SharedString::from),
                "{session_id}"
            );
        }
    });
    assert!(
        cx.debug_bounds("session-message-participant-1").is_none(),
        "an unknown participant is not a link"
    );
    let link = cx
        .debug_bounds("session-message-participant-0")
        .expect("the sender links to its session");
    cx.simulate_click(link.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let (active_session_id, scroll_top) =
        active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
            (
                view.thread.read(cx).session_id().clone(),
                view.list_state.logical_scroll_top().item_ix,
            )
        });
    assert_eq!(active_session_id, acp_v2::SessionId::new("child"));
    assert_eq!(
        scroll_top, 3,
        "the link opens the subagent at its view of the message"
    );
}

#[gpui::test]
async fn test_tool_call_session_reference_opens_its_session(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_subagent(
            root_session_id.clone(),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").title("Investigator"),
                cx,
            )
            .expect("ACP subagent")
    });
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    root.update(cx, |root, cx| {
        root.upsert_wire_tool_call(
            acp_v2::ToolCallUpdate::new("delegate")
                .title("Delegate")
                .status(acp_v2::ToolCallStatus::Completed)
                .content(vec![
                    acp_v2::SessionReference::new("child").into(),
                    acp_v2::SessionReference::new("unknown").into(),
                ]),
            cx,
        )
    })
    .expect("tool call");
    conversation_view.update(cx, |view, cx| view.expand_tool_call("delegate".into(), cx));
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("tool-call-session-reference-0-1").is_none(),
        "an unknown session is not a link"
    );
    let link = cx
        .debug_bounds("tool-call-session-reference-0-0")
        .expect("the reference links to its session");
    cx.simulate_click(link.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    let active_session_id = active_thread(&conversation_view, cx)
        .read_with(cx, |view, cx| view.thread.read(cx).session_id().clone());
    assert_eq!(active_session_id, acp_v2::SessionId::new("child"));
}
