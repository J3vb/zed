use super::*;

#[gpui::test]
async fn test_reported_usage_counts_each_interval_once(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation, cx) = setup_conversation_view(
        StubAgentServer::new(StubAgentConnection::new().with_receipt_submissions(true)),
        cx,
    )
    .await;
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    for output_tokens in [7, 7] {
        thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                    cx,
                )
                .expect("active interval");
            thread.add_output_tokens(Some(output_tokens - 3), cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.turn_fields.turn_tokens, Some(output_tokens - 3));
        });
        thread.update(cx, |thread, cx| {
            thread.add_output_tokens(Some(3), cx);
            let idle: acp_v2::StateUpdate = serde_json::from_value(serde_json::json!({
                "state": "idle", "stopReason": "end_turn"
            }))
            .expect("idle");
            thread
                .update_session_state(idle.clone(), cx)
                .expect("completion");
            thread
                .update_session_state(idle, cx)
                .expect("repeat in the same foreground update");
        });
        cx.run_until_parked();
        view.read_with(cx, |view, _| {
            assert_eq!(view.turn_fields.last_turn_tokens, Some(output_tokens));
            assert!(view.turn_fields.turn_started_at.is_none());
        });
    }
    thread.update(cx, |thread, cx| thread.add_output_tokens(Some(10), cx));
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.last_turn_tokens),
        Some(7),
        "background usage is not part of the finished turn"
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("next interval");
    });
    cx.run_until_parked();
    let generation = thread.read_with(cx, |thread, _| thread.activity_generation());
    view.update(cx, |view, cx| {
        view.update_turn_tokens(
            acp_thread::OutputTokensUpdate::Snapshot {
                activity_generation: generation - 1,
                output_tokens: 99,
            },
            cx,
        )
    });
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.turn_tokens),
        Some(0)
    );
    thread.update(cx, |thread, cx| {
        for output_tokens in [3, 5] {
            thread.update_token_usage(
                Some(acp_thread::TokenUsage {
                    output_tokens,
                    ..Default::default()
                }),
                cx,
            );
        }
        thread.update_usage(acp_v2::UsageUpdate::new().used(10).size(100), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.turn_tokens),
        Some(8)
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("native-style completion without an idle usage payload");
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.last_turn_tokens),
        Some(8)
    );
}

#[gpui::test]
async fn test_usage_events_from_previous_interval_do_not_enter_next_interval(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (conversation, cx) = setup_conversation_view(
        StubAgentServer::new(StubAgentConnection::new().with_receipt_submissions(true)),
        cx,
    )
    .await;
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        for output_tokens in [3, 5] {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("running");
            thread.update_token_usage(
                Some(acp_thread::TokenUsage {
                    output_tokens,
                    ..Default::default()
                }),
                cx,
            );
            if output_tokens == 3 {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                        cx,
                    )
                    .expect("first interval ends");
            }
        }
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.turn_tokens),
        Some(5)
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("cleanup");
    });
}

#[gpui::test]
async fn test_reported_usage_survives_thread_view_recreation(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation, cx) = setup_conversation_view(
        StubAgentServer::new(StubAgentConnection::new().with_receipt_submissions(true)),
        cx,
    )
    .await;
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running");
        thread.add_output_tokens(Some(7), cx);
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle");
    });
    cx.run_until_parked();
    let restored = conversation.update_in(cx, |view, window, cx| {
        let history = view.as_connected().expect("connected").conversation.clone();
        view.new_thread_view(thread.clone(), history, false, None, window, cx)
    });
    restored.read_with(cx, |view, _| {
        assert_eq!(view.turn_fields.last_turn_tokens, Some(7));
        assert!(view.turn_fields.turn_started_at.is_none());
    });
}

#[gpui::test]
async fn test_partial_context_usage_displays_only_reported_values(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    add_to_workspace(conversation.clone(), cx);
    cx.simulate_accessibility_activation();
    let thread = active_thread(&conversation, cx).read_with(cx, |view, _| view.thread.clone());
    for (patch, expected_label) in [
        (
            json!({"cost": {"amount": 0.42, "currency": "USD"}}),
            Some("0.42 USD"),
        ),
        (json!({"used": 0}), Some("0 tokens used · 0.42 USD")),
        (
            json!({"used": null, "size": 10000}),
            Some("10k token window · 0.42 USD"),
        ),
        (json!({"cost": null}), Some("10k token window")),
        (
            json!({"size": u64::MAX}),
            Some("18446744073710M token window"),
        ),
        (json!({"size": null}), None),
        (
            json!({"cumulativeUsage": {"totalTokens": 1_200_000}}),
            Some("1.2M total tokens"),
        ),
        (json!({"cumulativeUsage": null}), None),
    ] {
        thread.update(cx, |thread, cx| {
            thread.update_usage(serde_json::from_value(patch).expect("usage patch"), cx);
        });
        cx.run_until_parked();
        let tree = cx.update(|window, _| window.debug_a11y_tree_json().expect("rendered thread"));
        if let Some(label) = expected_label {
            assert!(
                tree.contains(&format!("\"{label}\"")),
                "missing usage label {label}"
            );
        } else {
            assert!(
                !tree.contains("token window")
                    && !tree.contains("tokens used")
                    && !tree.contains("total tokens")
                    && !tree.contains("0.42 USD")
            );
        }
    }
}

#[gpui::test]
async fn test_legacy_usage_updates_preserve_additive_presentation(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let complete = connection.defer_next_prompt_response();
    let (conversation, cx) = setup_conversation_view(StubAgentServer::new(connection), cx).await;
    let view = active_thread(&conversation, cx);
    let thread = view.read_with(cx, |view, _| view.thread.clone());
    message_editor(&conversation, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("legacy prompt", window, cx);
    });
    view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        assert!(!thread.uses_reported_activity());
        for output_tokens in [3, 5] {
            thread.update_token_usage(
                Some(acp_thread::TokenUsage {
                    output_tokens,
                    ..Default::default()
                }),
                cx,
            );
        }
        thread.update_usage(acp_v2::UsageUpdate::new().used(10).size(100), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.turn_tokens),
        Some(8)
    );
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("legacy completion");
    cx.run_until_parked();
    assert_eq!(
        view.read_with(cx, |view, _| view.turn_fields.last_turn_tokens),
        Some(8)
    );
}
