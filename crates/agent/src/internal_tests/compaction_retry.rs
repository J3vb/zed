use super::*;

#[gpui::test]
async fn test_native_compact_retry_repeats_cancelled_and_failed_compaction(
    cx: &mut TestAppContext,
) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| {
        thread.set_model(model.clone(), cx);
        thread
            .push_acp_user_block(
                ClientUserMessageId::new(),
                vec!["old user".into()],
                project.read(cx).path_style(cx),
                cx,
            )
            .expect("old user");
        thread
            .push_acp_agent_block("old answer".into(), cx)
            .expect("old answer");
    });
    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(session_id.clone(), Some(vec!["/compact".into()]), cx)
    });
    let receipt = receipt.await.expect("compact accepted");
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("compaction starts");
    assert_eq!(
        request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    cx.update(|cx| connection.cancel(&session_id, cx))
        .expect("cancellation succeeds");
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("cancelled"),
        acp_v2::StopReason::Cancelled
    );

    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry.await.expect("retry accepted").message_id,
        receipt.message_id
    );
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("retry compacts instead of resuming");
    assert_eq!(
        request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    fake.end_stream(&model, &request);
    completion
        .await
        .expect("driver completed")
        .expect_err("empty summary");

    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry
            .await
            .expect("failed compact retry accepted")
            .message_id,
        receipt.message_id
    );
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("failed compact retries summary");
    assert_eq!(
        request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    assert_eq!(
        request_texts_after_system(&request.messages),
        vec![
            "old user".to_string(),
            "old answer".to_string(),
            COMPACTION_PROMPT.to_string()
        ]
    );
    fake.send_text(&model, &request, "retained context");
    fake.end_stream(&model, &request);
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("compacted"),
        acp_v2::StopReason::EndTurn
    );
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(saved.messages.iter().filter(|message| matches!(message.as_ref(), Message::User(user) if user.id.message_id() == receipt.message_id)).count(), 1);

    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry
            .await
            .expect("completed compact retry accepted")
            .message_id,
        receipt.message_id
    );
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("already compacted"),
        acp_v2::StopReason::EndTurn
    );
}

#[gpui::test]
async fn test_retried_auto_compaction_terminalizes_each_attempt(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");

    cx.update(|cx| {
        let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
        settings.auto_compact = agent_settings::AutoCompactSettings {
            enabled: true,
            threshold: agent_settings::AutoCompactThreshold::Percentage(0.5),
        };
        agent_settings::AgentSettings::override_global(settings, cx);
        thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    });

    let first_prompt = cx.update(|cx| {
        connection.send_and_wait_for_completion(acp_thread.clone(), vec!["old user".into()], cx)
    });
    cx.run_until_parked();

    let first_request = fake
        .pending_completions()
        .pop()
        .expect("first user prompt should start a model request");
    fake.send_event(
        &model,
        &first_request,
        LanguageModelCompletionEvent::UsageUpdate(language_model::TokenUsage {
            input_tokens: 750_000,
            ..Default::default()
        }),
    );
    fake.send_text(&model, &first_request, "old assistant");
    fake.end_stream(&model, &first_request);
    cx.run_until_parked();
    first_prompt
        .await
        .expect("first user prompt should complete");

    let second_prompt = cx.update(|cx| {
        connection.send_and_wait_for_completion(acp_thread.clone(), vec!["new user".into()], cx)
    });
    cx.run_until_parked();

    let first_compaction_request = fake
        .pending_completions()
        .pop()
        .expect("token threshold should start automatic compaction");
    assert_eq!(
        first_compaction_request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    fake.send_error(
        &model,
        &first_compaction_request,
        LanguageModelCompletionError::from_provider_response(
            language_model::ANTHROPIC_PROVIDER_NAME,
            None,
            Some("rate_limit_error".to_string()),
            "Rate limit exceeded".to_string(),
            Some(Duration::ZERO),
            language_model::ProviderErrorCategory::RateLimit,
        ),
    );
    fake.end_stream(&model, &first_compaction_request);
    cx.run_until_parked();

    let second_compaction_request = fake
        .pending_completions()
        .pop()
        .expect("retryable error should start another compaction attempt");
    assert_eq!(
        second_compaction_request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    acp_thread.read_with(cx, |thread, _cx| {
        let statuses = thread
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                acp_thread::AgentThreadEntry::ContextCompaction(compaction) => {
                    Some(compaction.status.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            statuses,
            [
                acp_thread::ContextCompactionStatus::Failed,
                acp_thread::ContextCompactionStatus::InProgress,
            ]
        );
        assert!(thread.is_compacting());
    });

    fake.send_text(&model, &second_compaction_request, "summary");
    fake.end_stream(&model, &second_compaction_request);
    cx.run_until_parked();

    acp_thread.read_with(cx, |thread, _cx| {
        let statuses = thread
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                acp_thread::AgentThreadEntry::ContextCompaction(compaction) => {
                    Some(compaction.status.clone())
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            statuses,
            [
                acp_thread::ContextCompactionStatus::Failed,
                acp_thread::ContextCompactionStatus::Completed,
            ]
        );
        assert!(
            !thread.is_compacting(),
            "a successful retry must not leave an older attempt in progress"
        );
    });

    let final_request = fake
        .pending_completions()
        .pop()
        .expect("successful compaction should continue the user turn");
    assert_eq!(final_request.intent, Some(CompletionIntent::UserPrompt));
    fake.send_text(&model, &final_request, "new assistant");
    fake.end_stream(&model, &final_request);
    cx.run_until_parked();
    second_prompt
        .await
        .expect("user prompt should complete after the compaction retry");
}

#[gpui::test]
async fn test_native_compaction_cancellation_is_bridged_before_stop(cx: &mut TestAppContext) {
    let fake = init_test(cx);

    for (scenario, cancel_before_first_poll, partial_summary) in [
        ("before first poll", true, None),
        ("after initial update", false, None),
        (
            "after partial summary",
            false,
            Some("retained partial summary"),
        ),
    ] {
        let (_connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
        let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
        let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
        let model = fake.model("fake");

        cx.update(|cx| {
            let path_style = project.read(cx).path_style(cx);
            thread.update(cx, |thread, cx| {
                thread.set_model(model.clone(), cx);
                thread
                    .push_acp_user_block(
                        ClientUserMessageId::new(),
                        [acp_v2::ContentBlock::from("old user")],
                        path_style,
                        cx,
                    )
                    .expect("user content should be supported");
                thread
                    .push_acp_agent_block("old assistant".into(), cx)
                    .expect("agent content should be supported");
            });
        });

        let (response_stream, cancellation_task) = if cancel_before_first_poll {
            thread.update(cx, |thread, cx| {
                let response_stream = thread
                    .compact(ClientUserMessageId::new(), cx)
                    .expect("manual compaction should start");
                let cancellation_task = thread.cancel(cx);
                (response_stream, cancellation_task)
            })
        } else {
            let response_stream = thread
                .update(cx, |thread, cx| {
                    thread.compact(ClientUserMessageId::new(), cx)
                })
                .expect("manual compaction should start");
            cx.run_until_parked();

            let request = fake
                .pending_completions()
                .pop()
                .expect("manual compaction should reach the model");
            if let Some(partial_summary) = partial_summary {
                fake.send_text(&model, &request, partial_summary);
                cx.run_until_parked();
            }

            fake.send_event(
                &model,
                &request,
                LanguageModelCompletionEvent::UsageUpdate(language_model::TokenUsage {
                    input_tokens: 1234,
                    ..Default::default()
                }),
            );
            let cancellation_task = thread.update(cx, |thread, cx| {
                let cancellation = thread.cancel(cx);
                thread.prepare_local_turn(cx);
                cancellation
            });
            (response_stream, cancellation_task)
        };
        cancellation_task.await;
        thread.read_with(cx, |thread, _| {
            assert_eq!(
                thread.cumulative_token_usage(),
                language_model::TokenUsage::default(),
                "{scenario}: queued compaction usage must not apply after cancellation"
            );
        });

        let response = cx
            .update(|cx| {
                NativeAgentConnection::handle_thread_events(
                    response_stream,
                    acp_thread.downgrade(),
                    Some(agent.downgrade()),
                    cx,
                )
            })
            .await
            .expect("canceled compaction events should be bridged");
        assert_eq!(response, acp_v2::StopReason::Cancelled, "{scenario}");

        acp_thread.read_with(cx, |thread, cx| {
                let compactions = thread
                    .entries()
                    .iter()
                    .filter_map(|entry| match entry {
                        acp_thread::AgentThreadEntry::ContextCompaction(compaction) => {
                            Some(compaction)
                        }
                        _ => None,
                    })
                    .collect::<Vec<_>>();

                if cancel_before_first_poll {
                    assert!(
                        compactions.is_empty(),
                        "{scenario}: cancellation before the task's first poll must not create a late compaction"
                    );
                    assert!(!thread.is_compacting(), "{scenario}");
                    return;
                }

                let [compaction] = compactions.as_slice() else {
                    panic!("{scenario}: expected exactly one visible compaction");
                };
                assert_eq!(
                    compaction.status,
                    acp_thread::ContextCompactionStatus::Canceled,
                    "{scenario}"
                );
                assert!(!thread.is_compacting(), "{scenario}");
                assert_eq!(
                    compaction
                        .summary
                        .blocks()
                        .next()
                        .map(|block| block.to_markdown(cx)),
                    partial_summary,
                    "{scenario}"
                );
            });
    }
}
