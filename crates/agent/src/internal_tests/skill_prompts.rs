use super::*;

#[gpui::test]
async fn test_native_skill_command_releases_while_waiting_for_permission(cx: &mut TestAppContext) {
    use language_model::{LanguageModelToolUse, LanguageModelToolUseInput};

    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    cx.run_until_parked();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let fs = project.read_with(cx, |project, _| project.fs().clone());
    fs.write(Path::new("/a/file.txt"), b"retained")
        .await
        .expect("test file");
    let model = fake.model("fake");
    cx.update(|cx| {
        let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
        settings.tool_permissions.default = settings::ToolPermissionMode::Confirm;
        settings.tool_permissions.tools.clear();
        agent_settings::AgentSettings::override_global(settings, cx);
    });
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let mut skill = make_global_skill("release-skill", "Release skill");
    skill.embedded_body = Some("Do the requested work");
    agent.update(cx, |agent, _| {
        agent
            .projects
            .get_mut(&project.entity_id())
            .expect("project state")
            .skills = Arc::new(vec![skill]);
    });
    let (receipt, completion) = cx.update(|cx| {
        connection.submit_native(session_id.clone(), Some(vec!["/:release-skill".into()]), cx)
    });
    receipt.await.expect("skill accepted");
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("skill reaches model");
    let input = json!({"path": "a/file.txt"});
    fake.send_event(
        &model,
        &request,
        LanguageModelCompletionEvent::ToolUse(LanguageModelToolUse {
            id: "delete".into(),
            name: DeletePathTool::NAME.into(),
            raw_input: input.to_string(),
            input: LanguageModelToolUseInput::Json(input),
            is_input_complete: true,
            thought_signature: None,
        }),
    );
    fake.end_stream(&model, &request);
    cx.run_until_parked();
    assert!(acp_thread.read_with(cx, |thread, _| thread.is_waiting_for_confirmation()));
    let weak_thread = acp_thread.downgrade();
    drop(acp_thread);
    release_dropped_entities(cx);
    assert!(
        weak_thread.upgrade().is_none(),
        "command must not retain the last AcpThread owner"
    );
    assert!(agent.read_with(cx, |agent, _| !agent.sessions.contains_key(&session_id)));
    assert!(
        thread.read_with(cx, |thread, _| thread.is_turn_complete()),
        "release cancels model even with retained native Thread"
    );
    assert!(
        completion.await.is_err(),
        "release drops the Session-owned driver"
    );
}

#[gpui::test]
async fn test_native_prompt_rejects_unknown_content_before_dispatch(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let unknown = acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
        "_future",
        agent_client_protocol::schema::IndexMap::from([(
            "payload".into(),
            json!("private-payload"),
        )]),
    ));

    for text in ["ordinary prompt", "/compact"] {
        let content = vec![text.into(), unknown.clone()];
        assert!(connection.validate_prompt_content(&content).is_err());
        let error = acp_thread
            .update(cx, |thread, cx| thread.send(content, cx))
            .await
            .expect_err("unsupported content must not reach command dispatch or the model");
        assert!(error.to_string().contains("Native agent does not support"));
        assert!(!error.to_string().contains("private-payload"));
    }
    thread.update(cx, |thread, cx| {
        let path_style = project.read(cx).path_style(cx);
        assert!(
            thread
                .push_acp_user_block(
                    ClientUserMessageId::new(),
                    ["valid prefix".into(), unknown.clone()],
                    path_style,
                    cx,
                )
                .is_err()
        );
        assert!(thread.push_acp_agent_block(unknown, cx).is_err());
        assert!(thread.is_empty());
    });
    assert!(acp_thread.read_with(cx, |thread, _| thread.entries().is_empty()));
    assert!(fake.pending_completions().is_empty());
}

#[gpui::test]
async fn test_native_skill_prompt_preserves_v2_attachment_source(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (_connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    cx.run_until_parked();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let mut skill = make_global_skill("test-skill", "Test skill");
    skill.embedded_body = Some("skill instructions");
    agent.update(cx, |agent, _| {
        agent
            .projects
            .get_mut(&project.entity_id())
            .expect("project state")
            .skills = Arc::new(vec![skill]);
    });
    let prompt = vec![
        acp_v2::ContentBlock::Text(
            acp_v2::TextContent::new("/:test-skill  keep\nformatting").meta(
                acp_v2::Meta::from_iter([("source".into(), json!({"raw": true}))]),
            ),
        ),
        acp_v2::ContentBlock::ResourceLink(
            acp_v2::ResourceLink::new("attachment", "https://example.com/raw%20path")
                .icons(vec![acp_v2::Icon::new("https://example.com/icon.svg")]),
        ),
        acp_v2::ContentBlock::Resource(acp_v2::EmbeddedResource::new(
            acp_v2::EmbeddedResourceResource::TextResourceContents(
                acp_v2::TextResourceContents::new("attached text", "custom://raw/source").meta(
                    acp_v2::Meta::from_iter([("nested".into(), json!([null, true]))]),
                ),
            ),
        )),
    ];
    let send = acp_thread.update(cx, |thread, cx| thread.send(prompt.clone(), cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("skill reaches model");
    thread.read_with(cx, |thread, _| {
            let Some(Message::User(message)) = thread.last_message() else {
                panic!("skill should inject one model-context user message");
            };
            assert!(matches!(message.content.first(), Some(UserMessageContent::Text(text)) if text.contains("skill instructions")));
            assert_eq!(message.content.get(1), Some(&UserMessageContent::Text(" keep\nformatting".into())));
            assert!(matches!(message.content.get(3), Some(UserMessageContent::Text(text)) if text.contains("attached text")));
        });
    acp_thread.read_with(cx, |thread, _| {
        let Some(acp_thread::AgentThreadEntry::UserMessage(message)) = thread.entries().first()
        else {
            panic!("skill prompt should retain its source");
        };
        assert_eq!(message.content.source_blocks(), prompt.as_slice());
    });
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    send.await.expect("skill prompt should complete");
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(
        saved
            .messages
            .iter()
            .filter(|message| matches!(message.as_ref(), Message::User(_)))
            .count(),
        1,
        "skill expansion must reuse the accepted provider message"
    );
}
