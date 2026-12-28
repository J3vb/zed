use super::*;

async fn assert_failed_native_command_context(
    command: &str,
    reload: bool,
    cx: &mut TestAppContext,
) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let mut requests = setup_native_prompt_server(&project, cx);
    agent.update(cx, |agent, _| {
        agent
            .projects
            .get_mut(&project.entity_id())
            .expect("project state")
            .skills = Arc::new(vec![make_global_skill("missing-skill", "Missing skill")]);
    });
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let content = vec![command.into()];
    let (receipt, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), Some(content), cx));
    let receipt = receipt.await.expect("command accepted");
    if command == "/native-prompts.prepare" {
        requests
            .next()
            .await
            .expect("fetch prompt")
            .send(json!({"malformed": true}))
            .expect("malformed response");
    }
    completion
        .await
        .expect("driver completed")
        .expect_err("command preparation fails");
    assert!(fake.pending_completions().is_empty());
    let accepted_id = thread
        .read_with(cx, |thread, _| thread.last_user_message_id())
        .expect("accepted command retained");
    assert_eq!(accepted_id.message_id(), receipt.message_id);

    let (acp_thread, thread) = if reload {
        drop(thread);
        drop(acp_thread);
        release_dropped_entities(cx);
        agent.read_with(cx, |agent, _| {
            assert!(!agent.sessions.contains_key(&session_id));
        });
        let acp_thread = agent
            .update(cx, |agent, cx| {
                agent.open_thread(session_id.clone(), project.clone(), cx)
            })
            .await
            .expect("reload failed command");
        let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
        thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
        let (retry, completion) =
            cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
        assert_eq!(
            retry.await.expect("reloaded retry accepted").message_id,
            receipt.message_id
        );
        cx.run_until_parked();
        let request = fake
            .pending_completions_for(&model)
            .pop()
            .expect("reloaded retry resumes retained history");
        assert!(
            !request_texts_after_system(&request.messages)
                .iter()
                .any(|text| text.contains(command)),
            "reload retry must not send an unprepared command to the model"
        );
        cx.update(|cx| connection.cancel(&session_id, cx))
            .expect("cancellation succeeds");
        completion
            .await
            .expect("retry driver completed")
            .expect("retry cancelled");
        (acp_thread, thread)
    } else {
        (acp_thread, thread)
    };
    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(
            session_id.clone(),
            Some(vec!["ordinary follow-up".into()]),
            cx,
        )
    });
    receipt.await.expect("follow-up accepted");
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("follow-up reaches model");
    let expected_context = if reload {
        vec!["Continue where you left off", "ordinary follow-up"]
    } else {
        vec!["ordinary follow-up"]
    };
    assert_eq!(
        request_texts_after_system(&request.messages),
        expected_context,
        "failed preparation must not contaminate a subsequent model prompt"
    );
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert!(
        matches!(saved.messages.first().map(|message| message.as_ref()),
            Some(Message::User(marker)) if marker.id == accepted_id && marker.content.is_empty()),
        "the receipt and rewind target remain retained without unprepared provider content"
    );
    acp_thread.read_with(cx, |thread, cx| {
        assert!(thread.can_rewind_to(Some(&accepted_id), cx));
    });
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    completion
        .await
        .expect("follow-up driver completed")
        .expect("follow-up completed");
}

#[gpui::test]
async fn test_native_failed_mcp_follow_up_context(cx: &mut TestAppContext) {
    assert_failed_native_command_context("/native-prompts.prepare", false, cx).await;
}

#[gpui::test]
async fn test_native_failed_mcp_reload_context(cx: &mut TestAppContext) {
    assert_failed_native_command_context("/native-prompts.prepare", true, cx).await;
}

#[gpui::test]
async fn test_native_rewind_cancels_pending_mcp_prompt(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let mut requests = setup_native_prompt_server(&project, cx);
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    thread.update(cx, |thread, cx| thread.set_model(fake.model("fake"), cx));
    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(
            session_id.clone(),
            Some(vec!["/native-prompts.prepare".into()]),
            cx,
        )
    });
    receipt.await.expect("command accepted");
    // Holding the prompt response keeps the turn before model startup.
    let prompt_response = requests.next().await.expect("fetch prompt");
    let message_id = thread
        .read_with(cx, |thread, _| thread.last_user_message_id())
        .expect("accepted command retained");
    acp_thread
        .update(cx, |thread, cx| thread.rewind(message_id.clone(), cx))
        .await
        .expect("rewind accepted message");
    if prompt_response
        .send(json!({
            "messages": [{"role": "user", "content": {"type": "text", "text": "prepared"}}]
        }))
        .is_err()
    {
        log::debug!("Rewind already dropped the pending prompt fetch");
    }
    cx.run_until_parked();
    assert!(
        fake.pending_completions().is_empty(),
        "rewind must fence startup"
    );
    assert!(!thread.read_with(cx, |thread, _| thread.has_user_message(&message_id)));
    assert_eq!(
        completion.await.expect("settled").expect("cancelled"),
        acp_v2::StopReason::Cancelled
    );
}

#[gpui::test]
async fn test_native_failed_skill_follow_up_context(cx: &mut TestAppContext) {
    assert_failed_native_command_context("/:missing-skill do work", false, cx).await;
}

#[gpui::test]
async fn test_native_failed_skill_reload_context(cx: &mut TestAppContext) {
    assert_failed_native_command_context("/:missing-skill do work", true, cx).await;
}
