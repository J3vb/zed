use super::*;

#[gpui::test]
async fn test_load_session_restores_caller_title_only_without_saved_title(cx: &mut TestAppContext) {
    init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let database = cx
        .update(|cx| ThreadsDatabase::connect(cx))
        .await
        .expect("thread database should connect");

    let untitled_session_id = acp_v2::SessionId::new("untitled");
    let mut untitled_thread = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    untitled_thread.title = SharedString::default();
    database
        .save_thread(
            untitled_session_id.clone(),
            untitled_thread,
            PathList::new(&[Path::new("/a")]),
        )
        .await
        .expect("untitled thread should save");

    let titled_session_id = acp_v2::SessionId::new("titled");
    let mut titled_thread = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    titled_thread.title = "Saved title".into();
    database
        .save_thread(
            titled_session_id.clone(),
            titled_thread,
            PathList::new(&[Path::new("/a")]),
        )
        .await
        .expect("titled thread should save");

    let restored_untitled = cx
        .update(|cx| {
            connection.clone().load_session(
                untitled_session_id.clone(),
                project.clone(),
                PathList::new(&[Path::new("/a")]),
                Some("Sidebar title".into()),
                cx,
            )
        })
        .await
        .expect("untitled thread should load");
    cx.run_until_parked();
    restored_untitled.read_with(cx, |thread, _| {
        assert_eq!(thread.title(), Some("Sidebar title".into()));
        assert!(thread.has_provisional_title());
    });
    // The restored title is display-only, so it must not be written back
    // as the native thread's own title.
    let native_untitled =
        cx.update(|cx| native_thread_for_session(&agent, &untitled_session_id, cx));
    native_untitled.read_with(cx, |thread, _| assert_eq!(thread.title(), None));

    let restored_titled = cx
        .update(|cx| {
            connection.load_session(
                titled_session_id,
                project,
                PathList::new(&[Path::new("/a")]),
                Some("Stale title".into()),
                cx,
            )
        })
        .await
        .expect("titled thread should load");
    cx.run_until_parked();
    restored_titled.read_with(cx, |thread, _| {
        assert_eq!(thread.title(), Some("Saved title".into()));
        assert!(!thread.has_provisional_title());
    });
}

#[gpui::test]
async fn test_load_session_replays_provider_native_compaction(cx: &mut TestAppContext) {
    init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let mut saved_thread = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    saved_thread.messages.push(Arc::new(Message::Compaction(
        CompactionInfo::ProviderNative {
            provider: LanguageModelProviderId::from("openai".to_string()),
            items: vec![json!({"type": "compaction", "encrypted_content": "opaque state"})],
        },
    )));
    let restored_session_id = acp_v2::SessionId::new("provider-native-compaction");
    let database = cx
        .update(|cx| ThreadsDatabase::connect(cx))
        .await
        .expect("thread database should connect");
    database
        .save_thread(
            restored_session_id.clone(),
            saved_thread,
            PathList::new(&[Path::new("/a")]),
        )
        .await
        .expect("provider-native compaction should save");

    let restored = cx
        .update(|cx| {
            connection.load_session(
                restored_session_id,
                project,
                PathList::new(&[Path::new("/a")]),
                None,
                cx,
            )
        })
        .await
        .expect("provider-native compaction should load");
    cx.run_until_parked();
    restored.read_with(cx, |thread, _| {
        let Some(acp_thread::AgentThreadEntry::ContextCompaction(compaction)) =
            thread.entries().last()
        else {
            panic!("provider-native replay should create a compaction entry");
        };
        assert_eq!(
            compaction.status,
            acp_thread::ContextCompactionStatus::Completed
        );
        assert!(compaction.summary.source_blocks().is_empty());
        assert!(!thread.is_compacting());
    });
}

#[gpui::test]
async fn test_native_tool_names_survive_reused_ids_and_reload(cx: &mut TestAppContext) {
    use language_model::{LanguageModelToolUse, LanguageModelToolUseInput};

    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("thread");
    let fs = project.read_with(cx, |project, _| project.fs().clone());
    fs.write(Path::new("/a/file.txt"), b"retained file contents")
        .await
        .expect("test file should be written");
    cx.update(|cx| {
        let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
        settings.tool_permissions.default = settings::ToolPermissionMode::Allow;
        settings.tool_permissions.tools.clear();
        agent_settings::AgentSettings::override_global(settings, cx);
        thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    });

    for tool_name in ["read_file", "unavailable_tool"] {
        let prompt_task = cx.update(|cx| {
            connection.send_and_wait_for_completion(
                acp_thread.clone(),
                vec!["use a tool".into()],
                cx,
            )
        });
        cx.run_until_parked();
        let request = fake
            .pending_completions_for(&model)
            .pop()
            .expect("user prompt should reach the model");
        let input = json!({"path": "a/file.txt"});
        fake.send_event(
            &model,
            &request,
            LanguageModelCompletionEvent::ToolUse(LanguageModelToolUse {
                id: "reused_id".into(),
                name: tool_name.into(),
                raw_input: input.to_string(),
                input: LanguageModelToolUseInput::Json(input),
                is_input_complete: true,
                thought_signature: None,
            }),
        );
        fake.end_stream(&model, &request);
        cx.run_until_parked();
        let request = fake
            .pending_completions_for(&model)
            .pop()
            .expect("tool result should reach the model");
        assert_eq!(request.intent, Some(CompletionIntent::ToolResults));
        fake.send_text(&model, &request, "done");
        fake.end_stream(&model, &request);
        cx.run_until_parked();
        prompt_task.await.expect("native tool turn should complete");
    }

    let tool_names = |thread: &AcpThread| {
        thread
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                acp_thread::AgentThreadEntry::ToolCall(tool_call) => Some((
                    tool_call.id.clone(),
                    tool_call.tool_name.clone(),
                    std::mem::discriminant(&tool_call.status()),
                )),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    let live_tool_names = acp_thread.read_with(cx, |thread, _| tool_names(thread));
    let [
        (read_file_id, read_file_name, read_file_status),
        (unavailable_id, unavailable_name, unavailable_status),
    ] = live_tool_names.as_slice()
    else {
        panic!("native turns should produce two distinct ACP tool calls");
    };
    assert_ne!(read_file_id, unavailable_id);
    assert_eq!(read_file_name.as_deref(), Some("read_file"));
    assert_eq!(
        *read_file_status,
        std::mem::discriminant(&acp_thread::ToolCallStatus::Completed)
    );
    assert_eq!(unavailable_name.as_deref(), Some("unavailable_tool"));
    assert_eq!(
        *unavailable_status,
        std::mem::discriminant(&acp_thread::ToolCallStatus::Failed)
    );

    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);

    let restored = cx
        .update(|cx| {
            connection.clone().load_session(
                session_id,
                project,
                PathList::new(&[Path::new("/a")]),
                None,
                cx,
            )
        })
        .await
        .expect("native tool session should reload");
    cx.run_until_parked();
    assert_eq!(
        restored.read_with(cx, |thread, _| tool_names(thread)),
        live_tool_names
    );
}

#[gpui::test]
async fn test_threads_flushed_to_database_on_app_quit(cx: &mut TestAppContext) {
    init_test(cx);

    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));

    // A second session whose thread stays empty must be skipped by the
    // quit flush rather than persisted as an empty row.
    let empty_acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    let empty_session_id = cx.update(|cx| empty_acp_thread.read(cx).session_id().clone());

    // Give the first thread content so it's no longer an empty draft, plus
    // an in-progress draft prompt that the flush must capture.
    cx.update(|cx| {
        let path_style = project.read(cx).path_style(cx);
        thread.update(cx, |thread, cx| {
            thread
                .push_acp_user_block(
                    ClientUserMessageId::new(),
                    [acp_v2::ContentBlock::from("hello from the user")],
                    path_style,
                    cx,
                )
                .expect("user content should be supported");
        });
        acp_thread.update(cx, |acp_thread, cx| {
            acp_thread.set_draft_prompt(
                Some(vec![acp_v2::ContentBlock::from("draft in progress")]),
                cx,
            );
        });
    });
    cx.run_until_parked();

    // Reproduce the orphaned state from the bug: the sidebar metadata and
    // serialized panel still reference the session, but the per-session
    // async content save never landed, so the content row is absent.
    let database = cx.update(|cx| ThreadsDatabase::connect(cx)).await.unwrap();
    database.delete_thread(session_id.clone()).await.unwrap();
    assert!(
        database
            .load_thread(session_id.clone())
            .await
            .unwrap()
            .is_none(),
        "precondition: content row should be missing before the quit flush"
    );

    // Quit through the real shutdown path so the `on_app_quit`
    // registration is exercised, not just the flush itself.
    cx.update(|cx| cx.shutdown());

    let restored = database
        .load_thread(session_id.clone())
        .await
        .unwrap()
        .expect("thread content should be persisted to the database on quit");
    assert_eq!(
        restored.messages.len(),
        1,
        "the user message should survive the quit flush"
    );
    assert_eq!(
        restored.draft_prompt,
        Some(vec![acp_v2::ContentBlock::from("draft in progress")]),
        "the current draft prompt should be captured by the quit flush"
    );
    assert!(
        database
            .load_thread(empty_session_id)
            .await
            .unwrap()
            .is_none(),
        "empty threads should not be persisted by the quit flush"
    );
}
