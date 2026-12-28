use super::*;

#[gpui::test]
async fn test_generic_permissions_settle_on_cancellation_refusal_and_rewind(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for lifecycle in [
        "idle cancel",
        "turn cancel",
        "reported cancel",
        "reported idle cancel",
        "refusal",
        "refusal without user",
        "refusal after tool",
        "local refusal",
        "local refusal after tool",
        "rewind",
    ] {
        let thread = if matches!(
            lifecycle,
            "reported cancel"
                | "reported idle cancel"
                | "local refusal"
                | "local refusal after tool"
        ) {
            new_receipt_test_thread(cx).await.0
        } else {
            new_test_thread(cx).await
        };
        let (events, _subscription) = track_permission_events(&thread, cx);
        let client_id = ClientUserMessageId::new();
        thread.update(cx, |thread, cx| {
            if lifecycle != "refusal without user" {
                thread.push_user_content_block(None, "retained".into(), cx);
            }
            if matches!(
                lifecycle,
                "reported cancel" | "local refusal" | "local refusal after tool"
            ) {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                        cx,
                    )
                    .expect("reported running activity");
            }
        });
        let running_turn = matches!(
            lifecycle,
            "turn cancel" | "refusal" | "refusal without user" | "refusal after tool"
        )
        .then(|| start_test_turn(&thread, cx));
        let (first_id, first_response) = thread.update(cx, |thread, cx| {
            thread
                .request_permission(test_generic_permission_request(thread, "first-choice"), cx)
                .expect("permission before rollback boundary")
        });
        thread.update(cx, |thread, cx| {
            if lifecycle != "refusal without user" {
                thread.push_user_content_block(Some(client_id.clone()), "remove me".into(), cx);
            }
            if matches!(lifecycle, "refusal after tool" | "local refusal after tool") {
                thread
                    .upsert_tool_call(
                        acp_v1::ToolCall::new("finished-tool", "Finished operation")
                            .status(acp_v1::ToolCallStatus::Completed)
                            .raw_output(json!("completed output")),
                        cx,
                    )
                    .expect("completed tool before refusal");
            }
        });
        let (second_id, second_response) = thread.update(cx, |thread, cx| {
            thread
                .request_permission(test_generic_permission_request(thread, "second-choice"), cx)
                .expect("permission after rollback boundary")
        });
        if lifecycle == "reported idle cancel" {
            thread.update(cx, |thread, cx| {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(
                            acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
                        ),
                        cx,
                    )
                    .expect("reported idle is independent of pending requests");
                assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
                assert_eq!(thread.pending_permission_requests().count(), 2);
            });
        }
        let entry_count_before_stop = thread.read_with(cx, |thread, _| thread.entries().len());
        if let Some((complete, turn)) = running_turn {
            if matches!(
                lifecycle,
                "refusal" | "refusal without user" | "refusal after tool"
            ) {
                complete
                    .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::Refusal)))
                    .expect("backend still running");
            } else {
                let cancellation = thread.update(cx, |thread, cx| thread.cancel(cx));
                thread.read_with(cx, |thread, _| {
                    assert_eq!(thread.pending_permission_requests().count(), 0);
                });
                complete
                    .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
                    .expect("backend still running after local cancellation");
                cancellation.await.expect("cancellation succeeds");
            }
            turn.await.expect("turn settles");
        } else if matches!(lifecycle, "local refusal" | "local refusal after tool") {
            thread.update(cx, |thread, cx| {
                thread.finish_local_turn(acp_v2::StopReason::Refusal, cx)
            });
            thread.update(cx, |thread, cx| {
                assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(
                            acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
                        ),
                        cx,
                    )
                    .expect("local driver reports refusal");
            });
        } else if lifecycle == "rewind" {
            thread
                .update(cx, |thread, cx| thread.rewind(client_id, cx))
                .await
                .expect("rewind succeeds");
        } else if lifecycle == "reported cancel" {
            let cancellation = thread.update(cx, |thread, cx| thread.cancel(cx));
            thread.update(cx, |thread, cx| {
                assert_eq!(thread.pending_permission_requests().count(), 0);
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                        cx,
                    )
                    .expect("reported cancellation completion");
            });
            cancellation.await.expect("cancellation succeeds");
        } else {
            thread
                .update(cx, |thread, cx| thread.cancel(cx))
                .await
                .expect("cancellation succeeds");
        }
        thread.update(cx, |thread, cx| {
            assert_eq!(
                thread.pending_permission_requests().count(),
                0,
                "{lifecycle}"
            );
            if matches!(lifecycle, "refusal without user" | "local refusal") {
                assert!(thread.entries().is_empty());
            } else if matches!(lifecycle, "refusal after tool" | "local refusal after tool") {
                assert_eq!(thread.entries().len(), entry_count_before_stop);
                let (_, call) = thread
                    .tool_call(&"finished-tool".into())
                    .expect("refusal retains completed tool");
                assert_eq!(call.status(), ToolCallStatus::Completed);
            }
            thread.cancel_permission_request(first_id, cx);
            thread.cancel_permission_request(second_id, cx);
        });
        assert_eq!(
            *events.borrow(),
            [
                (true, first_id),
                (true, second_id),
                (false, first_id),
                (false, second_id)
            ],
            "{lifecycle}"
        );
        assert_eq!(
            first_response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
        assert_eq!(
            second_response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
    }

    for asynchronous_failure in [false, true] {
        let fs = FakeFs::new(cx.executor());
        let project = Project::test(fs, [], cx).await;
        let (connection, truncate_gate): (Rc<dyn AgentConnection>, _) = if asynchronous_failure {
            let connection = Rc::new(StubAgentConnection::new());
            let gate = connection.defer_next_truncate();
            (connection, Some(gate))
        } else {
            (
                Rc::new(FakeAgentConnection::new().without_truncate_support()),
                None,
            )
        };
        let thread = cx
            .update(|cx| {
                connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
            })
            .await
            .expect("rewind test thread");
        let (events, _subscription) = track_permission_events(&thread, cx);
        let client_id = ClientUserMessageId::new();
        let (id, response) = thread.update(cx, |thread, cx| {
            thread.push_user_content_block(Some(client_id.clone()), "keep me".into(), cx);
            thread
                .request_permission(test_generic_permission_request(thread, "keep-choice"), cx)
                .expect("permission before failed rewind")
        });
        let mut rewind = thread.update(cx, |thread, cx| thread.rewind(client_id.clone(), cx));
        cx.run_until_parked();
        assert_eq!(*events.borrow(), [(true, id)]);
        if asynchronous_failure {
            assert!((&mut rewind).now_or_never().is_none());
        }
        drop(truncate_gate);
        assert!(rewind.await.is_err());
        thread.read_with(cx, |thread, _| {
            assert_eq!(thread.entries().len(), 1);
            assert!(thread.permission_request(id).is_some());
            assert_eq!(thread.pending_permission_requests().count(), 1);
        });
        assert_eq!(*events.borrow(), [(true, id)]);
        if asynchronous_failure {
            thread
                .update(cx, |thread, cx| thread.rewind(client_id, cx))
                .await
                .expect("rewind succeeds after the backend failure");
            thread.read_with(cx, |thread, _| assert!(thread.entries().is_empty()));
        } else {
            thread.update(cx, |thread, cx| thread.cancel_permission_request(id, cx));
        }
        assert_eq!(*events.borrow(), [(true, id), (false, id)]);
        assert_eq!(
            response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
    }
}
