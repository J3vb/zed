use super::*;

#[gpui::test]
async fn test_compact_command_is_available(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs.clone(), [], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));

    let connection = NativeAgentConnection(agent.clone());
    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/")]),
                cx,
            )
        })
        .await
        .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        let commands = acp_thread.read(cx).available_commands();

        assert_eq!(
            commands,
            &[acp_v2::AvailableCommand::Command(
                acp_v2::Command::new(
                    COMPACT_COMMAND_NAME,
                    "Summarize the conversation so far to free up context",
                )
                .meta(acp_thread::meta_with_command_category(
                    acp_thread::CommandCategory::Native,
                ))
            )],
        );
    });
}

#[gpui::test]
async fn test_compact_prompt_routes_to_manual_compaction(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    let old_message_id = ClientUserMessageId::new();

    cx.update(|cx| {
        let path_style = project.read(cx).path_style(cx);
        thread.update(cx, |thread, cx| {
            thread.set_model(model.clone(), cx);
            thread
                .push_acp_user_block(
                    old_message_id,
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

    let prompt_task = cx.update(|cx| {
        connection.send_and_wait_for_completion(acp_thread.clone(), vec!["/compact".into()], cx)
    });
    cx.run_until_parked();

    let request = fake.pending_completions().pop().unwrap();
    assert_eq!(
        request.intent,
        Some(CompletionIntent::ThreadContextSummarization)
    );
    assert_eq!(
        request_texts_after_system(&request.messages),
        vec![
            "old user".to_string(),
            "old assistant".to_string(),
            COMPACTION_PROMPT.to_string(),
        ]
    );

    let compaction_id = acp_thread.read_with(cx, |thread, _| {
        let Some(acp_thread::AgentThreadEntry::ContextCompaction(compaction)) =
            thread.entries().last()
        else {
            panic!("native compaction should create an ACP-visible entry");
        };
        assert!(thread.is_compacting());
        assert!(compaction.is_in_progress());
        compaction.id.clone()
    });

    fake.send_text(&model, &request, "retained ");
    cx.run_until_parked();
    acp_thread.read_with(cx, |thread, cx| {
        let Some(acp_thread::AgentThreadEntry::ContextCompaction(compaction)) =
            thread.entries().last()
        else {
            panic!("native compaction entry should remain in the timeline");
        };
        assert!(compaction.is_in_progress());
        assert_eq!(
            compaction
                .summary
                .blocks()
                .next()
                .map(|block| block.to_markdown(cx)),
            Some("retained ")
        );
    });
    fake.send_text(&model, &request, "context");
    fake.end_stream(&model, &request);
    cx.run_until_parked();
    prompt_task
        .await
        .expect("native compaction should complete");
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(
            saved.messages.iter().filter(
                |message| matches!(message.as_ref(), Message::User(user) if user.content.is_empty()),
            ).count(),
            1,
            "successful compaction must not duplicate the accepted marker"
        );
    acp_thread.read_with(cx, |thread, cx| {
        let Some(acp_thread::AgentThreadEntry::ContextCompaction(compaction)) =
            thread.entries().last()
        else {
            panic!("completed native compaction should remain in the timeline");
        };
        assert_eq!(compaction.id, compaction_id);
        assert!(!thread.is_compacting());
        assert_eq!(
            compaction.status,
            acp_thread::ContextCompactionStatus::Completed
        );
        assert_eq!(
            compaction
                .summary
                .blocks()
                .next()
                .map(|block| block.to_markdown(cx)),
            Some("retained context")
        );
    });

    agent.update(cx, |agent, cx| agent.save_thread(thread.clone(), cx));
    cx.run_until_parked();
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
        .expect("compacted native session should reload");
    cx.run_until_parked();
    restored.read_with(cx, |thread, cx| {
        let compactions = thread
            .entries()
            .iter()
            .filter_map(|entry| match entry {
                acp_thread::AgentThreadEntry::ContextCompaction(compaction) => Some(compaction),
                _ => None,
            })
            .collect::<Vec<_>>();
        let [compaction] = compactions.as_slice() else {
            panic!("replay should restore exactly one compaction");
        };
        assert_eq!(
            compaction.status,
            acp_thread::ContextCompactionStatus::Completed
        );
        assert!(!thread.is_compacting());
        assert_eq!(
            compaction
                .summary
                .blocks()
                .next()
                .map(|block| block.to_markdown(cx)),
            Some("retained context")
        );
    });
}
