use super::*;

#[gpui::test]
async fn test_native_mcp_retry_and_display_rows_use_retained_ids(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let mut requests = setup_native_prompt_server(&project, cx);
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(
            session_id.clone(),
            Some(vec!["/native-prompts.prepare".into()]),
            cx,
        )
    });
    let receipt = receipt.await.expect("MCP command accepted");
    requests
        .next()
        .await
        .expect("fetch prompt")
        .send(json!({"malformed": true}))
        .expect("malformed response");
    completion
        .await
        .expect("driver completed")
        .expect_err("prompt fetch response invalid");

    let server_store = project.read_with(cx, |project, _| project.context_server_store());
    server_store.update(cx, |store, cx| {
        store
            .stop_server(&ContextServerId("native-prompts".into()), cx)
            .expect("stop server");
    });
    cx.run_until_parked();
    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry.await.expect("disconnected retry accepted").message_id,
        receipt.message_id
    );
    assert!(
        completion
            .await
            .expect("driver completed")
            .expect_err("server disconnected")
            .to_string()
            .contains("Context server not found")
    );
    assert!(
        fake.pending_completions().is_empty(),
        "a missing prompt catalog must not turn retry into a literal model prompt"
    );
    requests = setup_native_prompt_server(&project, cx);
    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry.await.expect("retry accepted").message_id,
        receipt.message_id
    );
    requests
        .next()
        .await
        .expect("retry fetches prompt again")
        .send(json!({"messages": [
            {"role": "assistant", "content": {"type": "text", "text": "prepared opening"}},
            {"role": "user", "content": {"type": "text", "text": "first expanded user"}},
            {"role": "assistant", "content": {"type": "text", "text": "prepared answer"}},
            {"role": "user", "content": {"type": "text", "text": "second expanded user"}}
        ]}))
        .expect("expanded prompt response");
    cx.run_until_parked();
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    let provider_ids = saved
        .messages
        .iter()
        .filter_map(|message| match message.as_ref() {
            Message::User(user) => Some(user.id.clone()),
            _ => None,
        })
        .collect::<Vec<_>>();
    assert_eq!(
        provider_ids.len(),
        3,
        "accepted header and two expanded users"
    );
    assert_eq!(provider_ids.iter().collect::<HashSet<_>>().len(), 3);
    assert_eq!(
        provider_ids.first().expect("accepted header").message_id(),
        receipt.message_id
    );
    assert!(
        matches!(saved.messages.first().map(|message| message.as_ref()),
            Some(Message::User(header)) if header.content.is_empty())
    );
    let displayed_ids = acp_thread.read_with(cx, |thread, cx| {
        thread
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                acp_thread::AgentThreadEntry::UserMessage(message) if message.indented => {
                    assert!(thread.can_rewind_to(message.client_id.as_ref(), cx));
                    message.client_id.clone()
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    });
    assert_eq!(
        displayed_ids.as_slice(),
        provider_ids.get(1..).expect("expanded provider ids"),
        "every editable display row has its actual provider rewind target"
    );
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("expanded prompt reaches model");
    assert_eq!(
        request
            .messages
            .iter()
            .skip(1)
            .map(|message| (message.role, message.string_contents()))
            .collect::<Vec<_>>(),
        vec![
            (language_model::Role::Assistant, "prepared opening".into()),
            (language_model::Role::User, "first expanded user".into()),
            (language_model::Role::Assistant, "prepared answer".into()),
            (language_model::Role::User, "second expanded user".into()),
        ],
        "the empty accepted header must not reorder the assistant-first MCP expansion"
    );
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("expanded"),
        acp_v2::StopReason::EndTurn
    );

    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry.await.expect("prepared retry accepted").message_id,
        receipt.message_id
    );
    cx.run_until_parked();
    assert!(
        requests.next().now_or_never().is_none(),
        "prepared history retry must not fetch or inject the prompt again"
    );
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("expanded history resumes");
    fake.send_text(&model, &request, "resumed");
    fake.end_stream(&model, &request);
    completion
        .await
        .expect("driver completed")
        .expect("resumed");
    acp_thread
        .update(cx, |thread, cx| {
            thread.rewind(
                displayed_ids.first().expect("first display row").clone(),
                cx,
            )
        })
        .await
        .expect("expanded first row remains a valid edit/regenerate rewind target");
    let rewound = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(
        rewound.messages.len(),
        2,
        "rewind retains the header and prior MCP assistant"
    );
    assert!(
        matches!(rewound.messages.first().map(|message| message.as_ref()),
            Some(Message::User(header)) if header.id.message_id() == receipt.message_id && header.content.is_empty())
    );
    assert_eq!(
        rewound.messages.get(1).map(|message| message.role()),
        Some(language_model::Role::Assistant)
    );
    thread.read_with(cx, |thread, _| {
        assert!(displayed_ids.iter().all(|id| !thread.has_user_message(id)));
    });
}

#[gpui::test]
async fn test_native_skill_retry_prepares_once_after_body_read_failure(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    cx.run_until_parked();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let fs = project.read_with(cx, |project, _| project.fs().clone());
    let mut skill = make_global_skill("retry-skill", "Retry skill");
    skill.directory_path = PathBuf::from("/a/retry-skill");
    skill.skill_file_path = skill.directory_path.join("SKILL.md");
    fs.create_dir(&skill.directory_path)
        .await
        .expect("skill directory");
    agent.update(cx, |agent, _| {
        agent
            .projects
            .get_mut(&project.entity_id())
            .expect("project state")
            .skills = Arc::new(vec![skill.clone()]);
    });

    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(
            session_id.clone(),
            Some(vec!["/:retry-skill do work".into()]),
            cx,
        )
    });
    let receipt = receipt.await.expect("skill accepted before body read");
    assert!(
        completion
            .await
            .expect("driver completed")
            .expect_err("missing body")
            .to_string()
            .contains("Failed to read skill body")
    );
    agent.update(cx, |agent, _| {
        agent
            .projects
            .get_mut(&project.entity_id())
            .expect("project state")
            .skills = Arc::new(Vec::new());
    });
    fs.write(
        &skill.skill_file_path,
        b"---\nname: retry-skill\ndescription: Retry skill\n---\n\nrestored instructions",
    )
    .await
    .expect("restore skill body");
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
        .expect("prepared skill reaches model");
    let texts = request_texts_after_system(&request.messages);
    assert!(
        texts
            .iter()
            .any(|text| text.contains("restored instructions") && text.contains("do work"))
    );
    assert!(!texts.iter().any(|text| text.contains("/:retry-skill")));
    cx.update(|cx| connection.cancel(&session_id, cx))
        .expect("cancellation succeeds");
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("cancelled"),
        acp_v2::StopReason::Cancelled
    );

    fs.remove_file(&skill.skill_file_path, Default::default())
        .await
        .expect("remove body after preparation");
    let (retry, completion) =
        cx.update(|cx| connection.submit_native(session_id.clone(), None, cx));
    assert_eq!(
        retry.await.expect("prepared retry accepted").message_id,
        receipt.message_id
    );
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("prepared history resumes without body read");
    assert!(
        request_texts_after_system(&request.messages)
            .iter()
            .any(|text| text.contains("restored instructions"))
    );
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    assert_eq!(
        completion
            .await
            .expect("driver completed")
            .expect("resumed"),
        acp_v2::StopReason::EndTurn
    );
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(
        saved
            .messages
            .iter()
            .filter(|message| matches!(message.as_ref(), Message::User(_)))
            .count(),
        1
    );
}
