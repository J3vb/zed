use super::*;

#[gpui::test]
async fn test_succeeding_canceled_toolcall(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let id = acp_v2::ToolCallId::new("test");

    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        let id = id.clone();
        move |_, thread, mut cx| {
            let id = id.clone();
            async move {
                thread
                    .update(&mut cx, |thread, cx| {
                        thread.handle_session_update(
                            acp_v1::SessionUpdate::ToolCall(
                                acp_v1::ToolCall::new(
                                    acp_v1::ToolCallId::new(id.0.clone()),
                                    "Label",
                                )
                                .kind(acp_v1::ToolKind::Fetch)
                                .status(acp_v1::ToolCallStatus::InProgress),
                            ),
                            cx,
                        )
                    })
                    .unwrap()
                    .unwrap();
                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
            }
            .boxed_local()
        }
    }));

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let request = thread.update(cx, |thread, cx| {
        thread.send_raw("Fetch https://example.com", cx)
    });

    run_until_first_tool_call(&thread, cx).await;

    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            &thread.entries[1],
            AgentThreadEntry::ToolCall(call) if call.status() == ToolCallStatus::InProgress
        ));
    });

    thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");

    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            &thread.entries[1],
            AgentThreadEntry::ToolCall(call) if call.status() == ToolCallStatus::Canceled
        ));
    });

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(id.0),
                    acp_v1::ToolCallUpdateFields::new().status(acp_v1::ToolCallStatus::Completed),
                )),
                cx,
            )
        })
        .unwrap();

    request.await.unwrap();

    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            &thread.entries[1],
            AgentThreadEntry::ToolCall(call) if call.status() == ToolCallStatus::Completed
        ));
    });
}

#[gpui::test]
async fn test_terminal_tool_call_update_closes_open_permission_request(cx: &mut TestAppContext) {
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

    let tool_call_id = acp_v2::ToolCallId::new("toolu_01completed_while_waiting");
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

    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new().status(acp_v1::ToolCallStatus::Completed),
                )),
                cx,
            )
        })
        .unwrap();

    thread.read_with(cx, |thread, _cx| {
        let (_, tool_call) = thread
            .tool_call(&tool_call_id)
            .expect("tool call should exist");
        assert!(matches!(tool_call.status(), ToolCallStatus::Completed));
    });

    match permission_task.await {
        RequestPermissionOutcome::Cancelled => {}
        RequestPermissionOutcome::InterruptedByFollowUp | RequestPermissionOutcome::Selected(_) => {
            panic!("terminal tool call update should close pending permission request")
        }
    }
}

#[gpui::test]
async fn test_no_pending_edits_if_tool_calls_are_completed(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.background_executor.clone());
    fs.insert_tree(path!("/test"), json!({})).await;
    let project = Project::test(fs, [path!("/test").as_ref()], cx).await;

    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        move |_, thread, mut cx| {
            async move {
                thread
                    .update(&mut cx, |thread, cx| {
                        thread.handle_session_update(
                            acp_v1::SessionUpdate::ToolCall(
                                acp_v1::ToolCall::new("test", "Label")
                                    .kind(acp_v1::ToolKind::Edit)
                                    .status(acp_v1::ToolCallStatus::Completed)
                                    .content(vec![acp_v1::ToolCallContent::Diff(
                                        acp_v1::Diff::new("/test/test.txt", "foo"),
                                    )]),
                            ),
                            cx,
                        )
                    })
                    .unwrap()
                    .unwrap();
                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
            }
            .boxed_local()
        }
    }));

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    cx.update(|cx| thread.update(cx, |thread, cx| thread.send(vec!["Hi".into()], cx)))
        .await
        .unwrap();

    assert!(cx.read(|cx| !thread.read(cx).has_pending_edit_tool_calls()));
}

#[gpui::test]
async fn test_tool_call_not_found_creates_failed_entry(cx: &mut TestAppContext) {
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

    // Try to update a tool call that doesn't exist
    let nonexistent_id = acp_v2::ToolCallId::new("nonexistent-tool-call");
    thread.update(cx, |thread, cx| {
        let result = thread.handle_session_update(
            acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                acp_v1::ToolCallId::new(nonexistent_id.0.clone()),
                acp_v1::ToolCallUpdateFields::new().status(acp_v1::ToolCallStatus::Completed),
            )),
            cx,
        );

        // The update should succeed (not return an error)
        assert!(result.is_ok());

        // There should now be exactly one entry in the thread
        assert_eq!(thread.entries.len(), 1);

        // The entry should be a failed tool call
        if let AgentThreadEntry::ToolCall(tool_call) = &thread.entries[0] {
            assert_eq!(tool_call.id, nonexistent_id);
            assert!(matches!(tool_call.status(), ToolCallStatus::Failed));
            assert_eq!(tool_call.kind(), &acp_v2::ToolKind::Fetch);

            // Check that the content contains the error message
            assert_eq!(tool_call.content().len(), 1);
            if let ToolCallContent::ContentBlock {
                block: content_block,
                ..
            } = &tool_call.content()[0]
            {
                let markdown = content_block.plain_markdown().expect("expected markdown");
                assert!(markdown.read(cx).source().contains("Tool call not found"));
            } else {
                panic!("Expected ContentBlock, got: {:?}", tool_call.content()[0]);
            }
        } else {
            panic!("Expected ToolCall entry, got: {:?}", thread.entries[0]);
        }
    });
}
