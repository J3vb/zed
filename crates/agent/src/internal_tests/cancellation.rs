use super::*;

#[gpui::test]
async fn test_native_stop_does_not_wait_for_uncooperative_tool(cx: &mut TestAppContext) {
    use crate::tests::test_tools::DelayTool;
    use language_model::{LanguageModelToolUse, LanguageModelToolUseInput};

    let fake = init_test(cx);
    let database = cx
        .update(|cx| ThreadsDatabase::connect(cx))
        .await
        .expect("connect threads database");
    let tool_use_id: language_model::LanguageModelToolUseId = "held".into();
    let stored_result = |snapshot: &DbThread| {
        snapshot
            .messages
            .iter()
            .enumerate()
            .find_map(|(index, message)| {
                let result = message.as_agent_message()?.tool_results.get(&tool_use_id)?;
                Some((index, result.is_error, result.text_contents()))
            })
    };
    for rewind in [false, true] {
        let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
        let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
        let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
        let model = fake.model("fake");
        cx.update(|cx| {
            let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
            for profile in settings.profiles.values_mut() {
                profile.tools.insert(DelayTool::NAME.into(), true);
            }
            agent_settings::AgentSettings::override_global(settings, cx);
        });
        thread.update(cx, |thread, cx| {
            thread.set_model(model.clone(), cx);
            thread.add_tool(DelayTool);
            thread.set_title("Stable title".into(), cx);
        });
        let (receipt, completion) = cx.update(|cx| {
            connection.submit_native(session_id.clone(), Some(vec!["first".into()]), cx)
        });
        receipt.await.expect("first accepted");
        let first_message_id = thread
            .read_with(cx, |thread, _| thread.last_user_message_id())
            .expect("first user");
        cx.run_until_parked();
        let request = fake
            .pending_completions_for(&model)
            .pop()
            .expect("first reaches model");
        fake.send_event(
            &model,
            &request,
            LanguageModelCompletionEvent::ToolUse(LanguageModelToolUse {
                id: tool_use_id.clone(),
                name: DelayTool::NAME.into(),
                raw_input: r#"{"ms":10000}"#.into(),
                input: LanguageModelToolUseInput::Json(json!({"ms": 10000})),
                is_input_complete: true,
                thought_signature: None,
            }),
        );
        fake.end_stream(&model, &request);
        cx.run_until_parked();
        acp_thread.read_with(cx, |thread, _| {
            assert!(
                thread.entries().iter().any(|entry| matches!(
                    entry,
                    acp_thread::AgentThreadEntry::ToolCall(call)
                        if call.status() == acp_thread::ToolCallStatus::InProgress
                )),
                "tool must start before cancellation"
            );
        });

        cx.update(|cx| connection.cancel(&session_id, cx))
            .expect("cancellation succeeds");
        cx.run_until_parked();
        assert_eq!(
            completion
                .now_or_never()
                .expect("Stop must not wait for the tool result")
                .expect("driver settled")
                .expect("cancelled"),
            acp_v2::StopReason::Cancelled
        );
        if rewind {
            acp_thread
                .update(cx, |thread, cx| thread.rewind(first_message_id.clone(), cx))
                .await
                .expect("rewind old owner before its result arrives");
        }

        let (receipt, completion) = cx.update(|cx| {
            connection.submit_native(session_id.clone(), Some(vec!["next".into()]), cx)
        });
        receipt
            .await
            .expect("next accepted before held tool returns");
        cx.run_until_parked();
        let request = fake
            .pending_completions_for(&model)
            .pop()
            .expect("next reaches model before held tool returns");
        fake.send_text(&model, &request, "next ");
        cx.run_until_parked();
        agent.read_with(cx, |agent, cx| {
            let session = agent.sessions.get(&session_id).expect("active session");
            assert!(
                session.can_skip_save_while_streaming(cx),
                "the successor's save key must settle before the late result"
            );
            assert!(session.pending_save.lock().is_none());
        });
        let saved_before_result = database
            .load_thread(session_id.clone())
            .await
            .expect("load thread before late result")
            .expect("persisted thread");
        assert_eq!(saved_before_result.title, "Stable title");
        assert!(saved_before_result.detailed_summary.is_none());
        let owner_index = stored_result(&saved_before_result).map(|(index, is_error, output)| {
            assert!(is_error);
            assert_eq!(output, "Tool canceled by user");
            index
        });
        assert_eq!(owner_index.is_some(), !rewind);
        cx.executor().advance_clock(Duration::from_secs(10));
        cx.run_until_parked();
        thread.read_with(cx, |thread, _| {
            assert!(
                thread.is_streaming_message(),
                "old cancellation cleanup must not flush the successor's partial"
            );
            let message = thread
                .last_received_or_pending_message()
                .expect("successor assistant message");
            assert!(
                message
                    .as_agent_message()
                    .expect("assistant message")
                    .tool_results
                    .is_empty(),
                "late tool results must not be inserted into the successor's native history"
            );
        });
        let persisted = database
            .load_thread(session_id.clone())
            .await
            .expect("load thread after late result")
            .expect("persisted thread");
        assert_eq!(persisted.title, saved_before_result.title);
        assert!(persisted.detailed_summary.is_none());
        assert_eq!(persisted.messages.len(), saved_before_result.messages.len());
        assert!(
            completion.clone().now_or_never().is_none(),
            "the successor must remain pending during the database check"
        );
        assert_eq!(
            stored_result(&persisted),
            owner_index.map(|index| (index, false, "Ding".to_owned())),
            "late output must be persisted only while its original owner is retained"
        );
        assert_eq!(
            fake.pending_completions_for(&model)
                .iter()
                .filter(|request| request.thread_id == Some(session_id.to_string()))
                .count(),
            1,
            "old cancellation cleanup must not start another request"
        );
        fake.send_text(&model, &request, "response");
        fake.end_stream(&model, &request);
        assert_eq!(
            completion
                .await
                .expect("next driver settled")
                .expect("done"),
            acp_v2::StopReason::EndTurn
        );
        acp_thread.read_with(cx, |thread, cx| {
            let markdown = thread.to_markdown(cx);
            assert!(markdown.contains("next response"));
            assert!(!markdown.contains("Ding"));
        });
    }
}

#[gpui::test]
async fn test_native_cancel_withdraws_pending_acceptance(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));

    // Match an already-signalled interrupt winning before the receipt task
    // has run, rather than cancelling a provider that has already started.
    let (submission, helper, cancellation, helper_id) = cx.update(|cx| {
        let submission = acp_thread.update(cx, |thread, cx| {
            thread.send(vec!["withdrawn receipt".into()], cx)
        });
        let helper = connection.send_and_wait_for_completion(
            acp_thread.clone(),
            vec!["withdrawn helper".into()],
            cx,
        );
        let helper_id = acp_thread.read(cx).latest_submission_id().expect("helper");
        assert_eq!(
            acp_thread.read(cx).foreground_activity(),
            acp_thread::ForegroundActivity::Idle
        );
        let cancellation = acp_thread.update(cx, |thread, cx| thread.cancel(cx));
        (submission, helper, cancellation, helper_id)
    });
    let submission_id = submission.id;
    cx.run_until_parked();
    cancellation.await.expect("cancellation succeeds");
    assert!(
        submission
            .await
            .expect("withdrawn receipt settles")
            .is_none()
    );
    assert_eq!(
        helper.await.expect("withdrawn helper settles"),
        acp_v2::StopReason::Cancelled
    );
    assert!(fake.pending_completions().is_empty());
    acp_thread.read_with(cx, |thread, _| {
        for id in [submission_id, helper_id] {
            assert!(matches!(
                thread.submission(id).expect("retained cancellation").state,
                acp_thread::SubmissionState::Cancelled
            ));
        }
        assert!(thread.entries().is_empty());
    });
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert!(
        !saved
            .messages
            .iter()
            .any(|message| matches!(message.as_ref(), Message::User(_)))
    );

    let accepted = cx.update(|cx| {
        connection.send_and_wait_for_completion(
            acp_thread.clone(),
            vec!["accepted then cancelled".into()],
            cx,
        )
    });
    cx.run_until_parked();
    assert_eq!(fake.pending_completions_for(&model).len(), 1);
    let cancellation = acp_thread.update(cx, |thread, cx| thread.cancel(cx));
    cancellation.await.expect("cancellation succeeds");
    assert_eq!(
        accepted.await.expect("accepted execution cancelled"),
        acp_v2::StopReason::Cancelled
    );

    let later = cx.update(|cx| {
        connection.send_and_wait_for_completion(acp_thread.clone(), vec!["later prompt".into()], cx)
    });
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("later submission reaches provider");
    assert!(
        request_texts_after_system(&request.messages)
            .iter()
            .all(|text| !text.contains("withdrawn"))
    );
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    assert_eq!(
        later.await.expect("later execution completes"),
        acp_v2::StopReason::EndTurn
    );
}
