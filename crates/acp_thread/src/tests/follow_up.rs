use super::*;

/// Tests that when a follow-up message is sent during generation,
/// the first turn completing does NOT clear `running_turn` because
/// it now belongs to the second turn.
#[gpui::test]
async fn test_follow_up_message_during_generation_does_not_clear_turn(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;

    // First handler waits for this signal before completing
    let (first_complete_tx, first_complete_rx) = futures::channel::oneshot::channel::<()>();
    let first_complete_rx = RefCell::new(Some(first_complete_rx));
    let (second_complete_tx, second_complete_rx) = oneshot::channel::<()>();
    let second_complete_rx = RefCell::new(Some(second_complete_rx));

    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        move |params, _thread, _cx| {
            let first_complete_rx = first_complete_rx.borrow_mut().take();
            let is_first = params
                .prompt
                .iter()
                .any(|c| matches!(c, acp_v2::ContentBlock::Text(t) if t.text.contains("first")));
            let second_complete_rx = if is_first {
                None
            } else {
                second_complete_rx.borrow_mut().take()
            };

            async move {
                if is_first {
                    // First handler waits until signaled
                    if let Some(rx) = first_complete_rx {
                        rx.await.ok();
                    }
                } else {
                    second_complete_rx
                        .expect("second completion receiver should be available")
                        .await?;
                }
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

    // Send first message (turn_id=1) - handler will block
    let first_request = thread.update(cx, |thread, cx| thread.send_raw("first", cx));
    cx.run_until_parked();
    assert_eq!(thread.read_with(cx, |t, _| t.turn_id), 1);
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    let (permission_id, permission_task) = thread
        .update(cx, |thread, cx| {
            thread.request_tool_call_authorization_with_id(
                acp_v1::ToolCall::new("permission", "Needs permission").into(),
                PermissionOptions::Flat(Vec::new()),
                AuthorizationKind::PermissionGrant,
                cx,
            )
        })
        .unwrap();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    // Send second message (turn_id=2) while first is still blocked
    // This calls cancel() which takes turn 1's running_turn and sets turn 2's
    let second_request = thread.update(cx, |thread, cx| thread.send_raw("second", cx));
    thread.read_with(cx, |thread, _| {
        let tool_id = acp_v2::ToolCallId::new("permission");
        assert!(thread.permission_request(permission_id).is_none());
        assert!(thread.permission_request_for_tool(&tool_id).is_none());
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert!(
            thread
                .tool_call(&tool_id)
                .expect("interrupted tool")
                .1
                .authorization_id()
                .is_none()
        );
    });
    assert!(matches!(
        permission_task.await,
        RequestPermissionOutcome::InterruptedByFollowUp
    ));
    assert_eq!(thread.read_with(cx, |t, _| t.turn_id), 2);
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    let running_turn_after_second_send =
        thread.read_with(cx, |thread, _| thread.running_turn.as_ref().map(|t| t.id));
    assert_eq!(
        running_turn_after_second_send,
        Some(2),
        "running_turn should be set to turn 2 after sending second message"
    );

    // Now signal first handler to complete
    first_complete_tx.send(()).ok();

    // First request completes - should NOT clear running_turn
    // because running_turn now belongs to turn 2
    first_request.await.unwrap();

    let running_turn_after_first =
        thread.read_with(cx, |thread, _| thread.running_turn.as_ref().map(|t| t.id));
    assert_eq!(
        running_turn_after_first,
        Some(2),
        "first turn completing should not clear running_turn (belongs to turn 2)"
    );
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    // Second request completes - SHOULD clear running_turn
    second_complete_tx
        .send(())
        .expect("second completion receiver should still be alive");
    second_request.await.unwrap();

    let running_turn_after_second = thread.read_with(cx, |thread, _| thread.running_turn.is_some());
    assert!(
        !running_turn_after_second,
        "second turn completing should clear running_turn"
    );
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_stale_cancelled_response_does_not_cancel_current_compaction(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;

    let (first_complete_tx, first_complete_rx) = futures::channel::oneshot::channel::<()>();
    let first_complete_rx = RefCell::new(Some(first_complete_rx));
    let compaction_id = ContextCompactionId("test-compaction".into());

    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
            let compaction_id = compaction_id.clone();
            move |params, thread, mut cx| {
                let first_complete_rx = first_complete_rx.borrow_mut().take();
                let is_first = params.prompt.iter().any(|content| {
                    matches!(content, acp_v2::ContentBlock::Text(text) if text.text.contains("first"))
                });
                let compaction_id = compaction_id.clone();

                async move {
                    if is_first {
                        if let Some(rx) = first_complete_rx {
                            rx.await
                                .expect("first completion sender should still be alive");
                        }

                        thread.update(&mut cx, |thread, cx| {
                            thread.push_context_compaction(
                                ContextCompaction {
                                    id: compaction_id,
                                    status: ContextCompactionStatus::InProgress,
                                    error: None,
                                    summary: MessageContent::default(),
                                    meta: None,
                                },
                                cx,
                            );
                        })?;

                        Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::Cancelled))
                    } else {
                        Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
                    }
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

    let first_request = thread.update(cx, |thread, cx| thread.send_raw("first", cx));
    assert_eq!(thread.read_with(cx, |thread, _| thread.turn_id), 1);

    let second_request = thread.update(cx, |thread, cx| thread.send_raw("second", cx));
    assert_eq!(thread.read_with(cx, |thread, _| thread.turn_id), 2);

    first_complete_tx
        .send(())
        .expect("first completion receiver should still be alive");

    let response = first_request
        .await
        .expect("first request should complete")
        .expect("first request should have response");
    assert_eq!(response.stop_reason, acp_v1::StopReason::Cancelled);

    thread.read_with(cx, |thread, _| {
        let compaction = thread
            .entries
            .iter()
            .find_map(|entry| {
                let AgentThreadEntry::ContextCompaction(compaction) = entry else {
                    return None;
                };
                (compaction.id == compaction_id).then_some(compaction)
            })
            .expect("compaction entry should exist");

        assert_eq!(
            compaction.status,
            ContextCompactionStatus::InProgress,
            "a stale cancelled response from an older turn should not cancel current compaction"
        );
    });

    second_request
        .await
        .expect("second request should complete");
}

#[gpui::test]
async fn test_send_omits_message_id_without_client_user_message_id_support(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;

    let connection = Rc::new(FakeAgentConnection::new().without_truncate_support());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let response = thread
        .update(cx, |thread, cx| thread.send_raw("test message", cx))
        .await;

    assert!(response.is_ok(), "send should not fail: {response:?}");
    thread.read_with(cx, |thread, _| {
        let AgentThreadEntry::UserMessage(message) = &thread.entries[0] else {
            panic!("expected first entry to be a user message")
        };
        assert_eq!(message.identity, MessageIdentity::Legacy(None));
        assert_eq!(message.client_id, None);
        assert!(message.is_optimistic);
    });
}

#[gpui::test]
async fn test_send_returns_cancelled_response_and_marks_tools_as_cancelled(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;

    let connection = Rc::new(FakeAgentConnection::new().on_user_message(
        move |_params, thread, mut cx| {
            async move {
                thread
                    .update(&mut cx, |thread, cx| {
                        thread.handle_session_update(
                            acp_v1::SessionUpdate::ToolCall(
                                acp_v1::ToolCall::new(
                                    acp_v1::ToolCallId::new("test-tool"),
                                    "Test Tool",
                                )
                                .kind(acp_v1::ToolKind::Fetch)
                                .status(acp_v1::ToolCallStatus::InProgress),
                            ),
                            cx,
                        )
                    })
                    .unwrap()
                    .unwrap();

                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::Cancelled))
            }
            .boxed_local()
        },
    ));

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let response = thread
        .update(cx, |thread, cx| thread.send_raw("test message", cx))
        .await;

    let response = response
        .expect("send should succeed")
        .expect("should have response");
    assert_eq!(
        response.stop_reason,
        acp_v1::StopReason::Cancelled,
        "response should have Cancelled stop_reason"
    );

    thread.read_with(cx, |thread, _| {
        let tool_entry = thread
            .entries
            .iter()
            .find_map(|e| {
                if let AgentThreadEntry::ToolCall(call) = e {
                    Some(call)
                } else {
                    None
                }
            })
            .expect("should have tool call entry");

        assert!(
            matches!(tool_entry.status(), ToolCallStatus::Canceled),
            "tool should be marked as Canceled when response is Cancelled, got {:?}",
            tool_entry.status()
        );
    });
}

#[gpui::test]
async fn test_stale_refusal_does_not_affect_follow_up_turn(cx: &mut TestAppContext) {
    assert_stale_completion_does_not_affect_follow_up_turn(Ok(acp_v1::StopReason::Refusal), cx)
        .await;
}

#[gpui::test]
async fn test_stale_error_does_not_affect_follow_up_turn(cx: &mut TestAppContext) {
    assert_stale_completion_does_not_affect_follow_up_turn(Err("first turn failed"), cx).await;
}

async fn assert_stale_completion_does_not_affect_follow_up_turn(
    backend_result: Result<acp_v1::StopReason, &'static str>,
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for drop_waiter in [false, true] {
        let thread = new_test_thread(cx).await;
        let (first_complete, first_request) = start_test_turn(&thread, cx);
        thread.update(cx, |thread, cx| {
            thread.push_user_content_block(None, "first".into(), cx);
            thread.push_assistant_content_block("first reply".into(), false, cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);

        let first_request = if drop_waiter {
            drop(first_request);
            None
        } else {
            Some(first_request)
        };
        first_complete
            .send(
                backend_result
                    .map(acp_v1::PromptResponse::new)
                    .map_err(|message| anyhow!(message)),
            )
            .expect("first backend should still be running");
        let (second_complete, second_request) = start_test_turn(&thread, cx);
        let capacities = thread.update(cx, |thread, cx| {
            thread.push_user_content_block(None, "second".into(), cx);
            thread.push_assistant_content_block("second reply".into(), false, cx);
            assert_eq!(thread.running_turn.as_ref().map(|turn| turn.id), Some(2));
            assert!(!thread.had_error());
            [2, 3].map(|index| {
                let content = test_message_content_mut(thread, index);
                content.source_blocks.reserve(32);
                content.source_blocks.capacity()
            })
        });
        let events = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            cx.subscribe(&thread, {
                let events = events.clone();
                move |_, event, _| {
                    let event = match event {
                        AcpThreadEvent::StatusChanged => "status changed",
                        AcpThreadEvent::EntriesRemoved(_) => "entries removed",
                        AcpThreadEvent::Stopped { .. } => "stopped",
                        AcpThreadEvent::Refusal => "refusal",
                        AcpThreadEvent::Error => "error",
                        _ => return,
                    };
                    events.borrow_mut().push(event);
                }
            })
        });
        cx.run_until_parked();
        if let Some(first_request) = first_request {
            assert_eq!(
                first_request
                    .await
                    .map(|response| response.map(|response| response.stop_reason))
                    .map_err(|error| error.to_string()),
                backend_result.map(Some).map_err(String::from)
            );
        }

        thread.read_with(cx, |thread, cx| {
            assert_eq!(thread.entries().len(), 4);
            for (index, capacity) in [2, 3].into_iter().zip(capacities) {
                assert_eq!(
                    test_message_content(thread, index).source_blocks.capacity(),
                    capacity
                );
            }
            assert_eq!(
                thread.to_markdown(cx),
                concat!(
                    "## User\n\nfirst\n\n",
                    "## Assistant\n\nfirst reply\n\n",
                    "## User\n\nsecond\n\n",
                    "## Assistant\n\nsecond reply\n\n",
                )
            );
            assert!(!thread.had_error());
            assert_eq!(thread.turn_id, 2);
            assert_eq!(thread.running_turn.as_ref().map(|turn| turn.id), Some(2));
            assert_eq!(thread.status(), ThreadStatus::Generating);
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Active { .. }
            ));
        });
        assert_eq!(*events.borrow(), Vec::<&str>::new());
        assert_eq!(cx.active_idle_sleep_preventions(), 1);

        second_complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("second backend should still be running");
        second_request.await.expect("second turn should complete");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}
