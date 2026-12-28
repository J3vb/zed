use super::*;

#[gpui::test]
async fn test_interleaved_permission_requests_preserve_session_buckets(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let root_session_id = acp_v2::SessionId::new("root");
    let child_session_id = acp_v2::SessionId::new("child");
    let (root, child, conversation) = cx.update(|cx| {
        let root = create_test_acp_thread(None, "root", connection.clone(), project.clone(), cx);
        let child = create_test_acp_thread(
            Some(root_session_id.clone()),
            "child",
            connection,
            project,
            cx,
        );
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(root.clone(), cx);
            conversation.register_thread(child.clone(), cx);
            conversation
        });
        (root, child, conversation)
    });
    drop(request_test_tool_authorization(
        &root, "root-a1", "allow", cx,
    ));
    drop(request_test_tool_authorization(
        &child, "child-b1", "allow", cx,
    ));
    drop(request_test_tool_authorization(
        &root, "root-a2", "allow", cx,
    ));
    cx.run_until_parked();

    for expected_tool in ["root-a1", "root-a2", "child-b1"] {
        let (session_id, request_id) = conversation.read_with(cx, |conversation, cx| {
            let (session_id, request) = conversation
                .pending_permission_request(&root_session_id, cx)
                .expect("next grouped request");
            assert_eq!(request.legacy_tool_call_id(), Some(&expected_tool.into()));
            if expected_tool.starts_with("root") {
                assert_eq!(session_id, root_session_id);
                assert_eq!(
                    conversation.pending_tool_call_for_session(&child_session_id, cx),
                    Some("child-b1".into())
                );
            } else {
                assert_eq!(session_id, child_session_id);
            }
            (session_id, request.id)
        });
        let owner = if session_id == root_session_id {
            &root
        } else {
            &child
        };
        cx.update(|cx| {
            owner.update(cx, |thread, cx| {
                thread.cancel_permission_request(request_id, cx)
            })
        });
        cx.run_until_parked();
    }
    conversation.read_with(cx, |conversation, cx| {
        assert!(
            conversation
                .pending_tool_call(&root_session_id, cx)
                .is_none()
        );
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&root_session_id, cx),
            0
        );
        assert_eq!(
            conversation.pending_tool_call_count_for_session(&child_session_id, cx),
            0
        );
    });
}

#[gpui::test]
async fn test_conversation_subagent_scoped_pending_tool_call(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());

    let parent_session_id = acp_v2::SessionId::new("parent");
    let subagent_session_id = acp_v2::SessionId::new("subagent");
    let (parent_thread, subagent_thread, conversation) = cx.update(|cx| {
        let parent_thread =
            create_test_acp_thread(None, "parent", connection.clone(), project.clone(), cx);
        let subagent_thread = create_test_acp_thread(
            Some(acp_v2::SessionId::new("parent")),
            "subagent",
            connection.clone(),
            project.clone(),
            cx,
        );
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(parent_thread.clone(), cx);
            conversation.register_thread(subagent_thread.clone(), cx);
            conversation
        });
        (parent_thread, subagent_thread, conversation)
    });

    let _parent_task =
        request_test_tool_authorization(&parent_thread, "parent-tc", "allow-parent", cx);
    let _subagent_task =
        request_test_tool_authorization(&subagent_thread, "subagent-tc", "allow-subagent", cx);

    // Querying with the subagent's session ID returns only the
    // subagent's own tool call (subagent path is scoped to its session)
    cx.read(|cx| {
        let (returned_session_id, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&subagent_session_id, cx)
            .expect("Expected subagent's pending tool call");
        assert_eq!(returned_session_id, subagent_session_id);
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("subagent-tc"));
    });

    // Querying with the parent's session ID returns the first pending
    // request in FIFO order across all sessions
    cx.read(|cx| {
        let (returned_session_id, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&parent_session_id, cx)
            .expect("Expected a pending tool call from parent query");
        assert_eq!(returned_session_id, parent_session_id);
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("parent-tc"));
    });
}

#[gpui::test]
async fn test_conversation_discovers_permission_pending_before_subagent_registration(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let parent_session_id = acp_v2::SessionId::new("parent");
    let subagent_session_id = acp_v2::SessionId::new("subagent");
    let (subagent_thread, conversation) = cx.update(|cx| {
        let parent_thread =
            create_test_acp_thread(None, "parent", connection.clone(), project.clone(), cx);
        let subagent_thread = create_test_acp_thread(
            Some(parent_session_id.clone()),
            "subagent",
            connection,
            project,
            cx,
        );
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(parent_thread, cx);
            conversation
        });
        (subagent_thread, conversation)
    });

    let _resolved_response =
        request_test_tool_authorization(&subagent_thread, "resolved-tool", "allow-child", cx);
    subagent_thread.update(cx, |thread, cx| {
        thread.authorize_tool_call(
            acp_v2::ToolCallId::new("resolved-tool"),
            SelectedPermissionOutcome::new(
                acp_v2::PermissionOptionId::new("allow-child"),
                acp_v2::PermissionOptionKind::AllowOnce,
            ),
            cx,
        );
    });
    let _response =
        request_test_tool_authorization(&subagent_thread, "child-tool", "allow-child", cx);
    cx.run_until_parked();
    assert!(subagent_thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    let _queued_response = cx.update(|cx| {
        let response = subagent_thread.update(cx, |thread, cx| {
            thread
                .request_tool_call_authorization(
                    acp_v1::ToolCall::new("queued-tool", "Queued permission").into(),
                    PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                        "allow-child",
                        "Allow",
                        acp_v2::PermissionOptionKind::AllowOnce,
                    )]),
                    acp_thread::AuthorizationKind::PermissionGrant,
                    cx,
                )
                .expect("queued permission request should succeed")
        });
        // Its request event is still queued when the initial state is read.
        conversation.update(cx, |conversation, cx| {
            conversation.register_thread(subagent_thread.clone(), cx);
        });
        response
    });
    let _later_response =
        request_test_tool_authorization(&subagent_thread, "later-tool", "allow-child", cx);

    for (tool_id, pending_count) in [("child-tool", 3), ("queued-tool", 2), ("later-tool", 1)] {
        let tool_id = acp_v2::ToolCallId::new(tool_id);
        conversation.read_with(cx, |conversation, cx| {
            assert_eq!(
                conversation.pending_tool_call_for_session(&subagent_session_id, cx),
                Some(tool_id.clone())
            );
            let (session_id, pending_tool_id, _) = conversation
                .pending_tool_call(&parent_session_id, cx)
                .expect("the root should discover the child's pending request");
            assert_eq!(session_id, subagent_session_id);
            assert_eq!(pending_tool_id, tool_id);
            assert_eq!(
                conversation.subagents_awaiting_permission(cx),
                vec![(subagent_session_id.clone(), pending_count)]
            );
        });
        conversation.update(cx, |conversation, cx| {
            conversation.authorize_tool_call(
                subagent_session_id.clone(),
                tool_id,
                SelectedPermissionOutcome::new(
                    acp_v2::PermissionOptionId::new("allow-child"),
                    acp_v2::PermissionOptionKind::AllowOnce,
                ),
                cx,
            );
        });
        cx.run_until_parked();
    }
    conversation.read_with(cx, |conversation, cx| {
        assert!(
            conversation
                .pending_tool_call(&parent_session_id, cx)
                .is_none()
        );
        assert!(conversation.subagents_awaiting_permission(cx).is_empty());
    });
}

#[gpui::test]
async fn test_conversation_parent_pending_tool_call_returns_first_across_threads(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());

    let session_id_a = acp_v2::SessionId::new("thread-a");
    let session_id_b = acp_v2::SessionId::new("thread-b");
    let (thread_a, thread_b, conversation) = cx.update(|cx| {
        let thread_a =
            create_test_acp_thread(None, "thread-a", connection.clone(), project.clone(), cx);
        let thread_b =
            create_test_acp_thread(None, "thread-b", connection.clone(), project.clone(), cx);
        let conversation = cx.new(|cx| {
            let mut conversation = Conversation::default();
            conversation.register_thread(thread_a.clone(), cx);
            conversation.register_thread(thread_b.clone(), cx);
            conversation
        });
        (thread_a, thread_b, conversation)
    });

    let _task_a = request_test_tool_authorization(&thread_a, "tc-a", "allow-a", cx);
    let _task_b = request_test_tool_authorization(&thread_b, "tc-b", "allow-b", cx);

    // Both threads are non-subagent, so pending_tool_call always returns
    // the first entry from permission_requests (FIFO across all sessions)
    cx.read(|cx| {
        let (returned_session_id, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&session_id_a, cx)
            .expect("Expected a pending tool call");
        assert_eq!(returned_session_id, session_id_a);
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("tc-a"));
    });

    // Querying with thread-b also returns thread-a's tool call,
    // because non-subagent queries always use permission_requests.first()
    cx.read(|cx| {
        let (returned_session_id, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&session_id_b, cx)
            .expect("Expected a pending tool call from thread-b query");
        assert_eq!(
            returned_session_id, session_id_a,
            "Non-subagent queries always return the first pending request in FIFO order"
        );
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("tc-a"));
    });

    // After authorizing thread-a's tool call, thread-b's becomes first
    cx.update(|cx| {
        conversation.update(cx, |conversation, cx| {
            conversation.authorize_tool_call(
                session_id_a.clone(),
                acp_v2::ToolCallId::new("tc-a"),
                SelectedPermissionOutcome::new(
                    acp_v2::PermissionOptionId::new("allow-a"),
                    acp_v2::PermissionOptionKind::AllowOnce,
                ),
                cx,
            );
        });
    });

    cx.run_until_parked();

    cx.read(|cx| {
        let (returned_session_id, tool_call_id, _) = conversation
            .read(cx)
            .pending_tool_call(&session_id_b, cx)
            .expect("Expected thread-b's tool call after thread-a's was authorized");
        assert_eq!(returned_session_id, session_id_b);
        assert_eq!(tool_call_id, acp_v2::ToolCallId::new("tc-b"));
    });
}
