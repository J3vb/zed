use super::*;

#[gpui::test]
async fn test_save_burst_preserves_in_flight_write(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/",
        json!({
            "a": {
                "file.txt": "hello"
            }
        }),
    )
    .await;
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));

    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });

    let model = fake.model("fake");
    thread.update(cx, |thread, cx| {
        thread.set_model(model.clone(), cx);
    });

    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    fake.send_last_text(&model, "world");
    fake.end_last(&model);
    send.await.unwrap();
    cx.run_until_parked();

    let database = cx.update(|cx| ThreadsDatabase::connect(cx)).await.unwrap();

    let [first_draft, second_draft, third_draft] = ["draft one", "draft two", "draft three"]
        .map(|text| vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(text))]);

    let (first_gate_tx, first_gate_rx) = oneshot::channel();
    database.set_write_gate(first_gate_rx);
    set_draft_and_save(&agent, &acp_thread, &thread, first_draft.clone(), cx);
    cx.run_until_parked();

    set_draft_and_save(&agent, &acp_thread, &thread, second_draft, cx);
    set_draft_and_save(&agent, &acp_thread, &thread, third_draft.clone(), cx);
    cx.run_until_parked();

    let (second_gate_tx, second_gate_rx) = oneshot::channel();
    database.set_write_gate(second_gate_rx);
    first_gate_tx.send(()).ok();
    cx.run_until_parked();

    let db_thread = database
        .load_thread(session_id.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        db_thread.draft_prompt,
        Some(first_draft),
        "save requests arriving during an in-flight write must not cancel it"
    );

    second_gate_tx.send(()).ok();
    cx.run_until_parked();

    let db_thread = database
        .load_thread(session_id.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        db_thread.draft_prompt,
        Some(third_draft),
        "the save worker must persist the latest snapshot of a burst"
    );
}

#[gpui::test]
async fn test_streaming_chunks_do_not_save_thread(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;
    let saves_before_stream = turn.database.save_count();

    for chunk in ["one ", "two ", "three"] {
        turn.fake.send_last_text(&turn.model, chunk);
        cx.run_until_parked();
    }
    assert_eq!(
        turn.database.save_count(),
        saves_before_stream,
        "streamed chunks must not save the thread"
    );

    turn.fake.end_last(&turn.model);
    send.await.unwrap();
    cx.run_until_parked();
    assert!(turn.database.save_count() > saves_before_stream);
    assert_eq!(
        turn.saved_markdown().await,
        "## User\n\nhello\n\n## Assistant\n\none two three\n"
    );
}

#[gpui::test]
async fn test_completed_message_saved_while_next_message_streams(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;

    turn.fake.send_last_event(
        &turn.model,
        LanguageModelCompletionEvent::StartMessage {
            message_id: "first".into(),
        },
    );
    turn.fake.send_last_text(&turn.model, "first message");
    turn.fake.send_last_event(
        &turn.model,
        LanguageModelCompletionEvent::StartMessage {
            message_id: "second".into(),
        },
    );
    turn.fake.send_last_text(&turn.model, "second mess");
    cx.run_until_parked();
    assert_eq!(
        turn.saved_markdown().await,
        "## User\n\nhello\n\n## Assistant\n\nfirst message\n",
        "a completed message must be saved even while the next one streams"
    );

    turn.fake.send_last_text(&turn.model, "age");
    turn.fake.end_last(&turn.model);
    send.await.unwrap();
    cx.run_until_parked();
    assert_eq!(
        turn.saved_markdown().await,
        "## User\n\nhello\n\n## Assistant\n\nfirst message\n\n## Assistant\n\nsecond message\n"
    );
}

#[gpui::test]
async fn test_cancelling_stream_saves_partial_message(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;

    turn.fake.send_last_text(&turn.model, "partial");
    cx.run_until_parked();
    turn.acp_thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");
    send.await.unwrap();
    cx.run_until_parked();
    assert_eq!(
        turn.saved_markdown().await,
        "## User\n\nhello\n\n## Assistant\n\npartial\n"
    );
}

#[gpui::test]
async fn test_settings_changes_save_while_message_streams(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;
    turn.fake.send_last_text(&turn.model, "one ");
    cx.run_until_parked();

    turn.thread.update(cx, |thread, cx| {
        thread.set_thinking_effort(Some("high".into()), cx);
    });
    cx.run_until_parked();
    assert_eq!(
        turn.saved_thread().await.thinking_effort.as_deref(),
        Some("high")
    );

    turn.thread
        .update(cx, |thread, cx| thread.mark_thread_only(cx));
    cx.run_until_parked();
    assert!(turn.saved_thread().await.thread_only);

    turn.thread
        .update(cx, |thread, cx| thread.set_title("Renamed".into(), cx));
    cx.run_until_parked();
    assert_eq!(turn.saved_thread().await.title, "Renamed");

    let draft = vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
        "next prompt",
    ))];
    turn.acp_thread.update(cx, |acp_thread, cx| {
        acp_thread.set_draft_prompt(Some(draft.clone()), cx);
    });
    // The thread view notifies the thread after a draft edit to request a save.
    turn.thread.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    assert_eq!(turn.saved_thread().await.draft_prompt, Some(draft));

    let saves_after_changes = turn.database.save_count();
    turn.fake.send_last_text(&turn.model, "two");
    cx.run_until_parked();
    assert_eq!(
        turn.database.save_count(),
        saves_after_changes,
        "streamed chunks after a saved change must not save the thread"
    );

    turn.fake.end_last(&turn.model);
    send.await.unwrap();
}

#[gpui::test]
async fn test_token_usage_does_not_save_while_message_streams(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;
    turn.fake.send_last_text(&turn.model, "one ");
    cx.run_until_parked();
    let saves_before_usage = turn.database.save_count();

    // Some providers, like Google, report usage with every streamed chunk.
    for output_tokens in [10, 20, 30] {
        turn.fake.send_last_event(
            &turn.model,
            LanguageModelCompletionEvent::UsageUpdate(language_model::TokenUsage {
                input_tokens: 100,
                output_tokens,
                ..Default::default()
            }),
        );
        cx.run_until_parked();
    }
    assert_eq!(turn.database.save_count(), saves_before_usage);

    turn.fake.end_last(&turn.model);
    send.await.unwrap();
    cx.run_until_parked();
    let expected_usage = language_model::TokenUsage {
        input_tokens: 100,
        output_tokens: 30,
        ..Default::default()
    };
    let saved_thread = turn.saved_thread().await;
    assert_eq!(saved_thread.cumulative_token_usage, expected_usage);
    assert_eq!(
        saved_thread
            .request_token_usage
            .into_values()
            .collect::<Vec<_>>(),
        vec![expected_usage]
    );
}

#[gpui::test]
async fn test_token_usage_saved_when_message_ends_without_content(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;
    // A titled thread doesn't generate a title when the turn ends, which
    // would otherwise save the thread.
    turn.thread
        .update(cx, |thread, cx| thread.set_title("Title".into(), cx));
    turn.send_start_message_with_usage(100);
    cx.run_until_parked();

    turn.fake.end_last(&turn.model);
    send.await.unwrap();
    cx.run_until_parked();
    assert_eq!(
        turn.saved_thread()
            .await
            .cumulative_token_usage
            .input_tokens,
        100
    );
}

#[gpui::test]
async fn test_token_usage_saved_when_cancelled_before_content(cx: &mut TestAppContext) {
    let (turn, send) = StreamingTurn::start(cx).await;
    // A titled thread doesn't generate a title when the turn ends, which
    // would otherwise save the thread.
    turn.thread
        .update(cx, |thread, cx| thread.set_title("Title".into(), cx));
    turn.send_start_message_with_usage(100);
    cx.run_until_parked();

    turn.acp_thread
        .update(cx, |thread, cx| thread.cancel(cx))
        .await
        .expect("cancellation succeeds");
    send.await.unwrap();
    cx.run_until_parked();
    assert_eq!(
        turn.saved_thread()
            .await
            .cumulative_token_usage
            .input_tokens,
        100
    );
}

struct StreamingTurn {
    fake: Arc<FakeLanguageModelProvider>,
    model: LanguageModel,
    acp_thread: Entity<AcpThread>,
    thread: Entity<Thread>,
    session_id: acp_v2::SessionId,
    database: Arc<ThreadsDatabase>,
}

impl StreamingTurn {
    async fn start(
        cx: &mut TestAppContext,
    ) -> (Self, Task<Result<Option<acp_thread::SubmissionResponse>>>) {
        let fake = init_test(cx);
        let (_connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
        let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());
        let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
        let model = fake.model("fake");
        thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
        let database = cx.update(|cx| ThreadsDatabase::connect(cx)).await.unwrap();

        let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["hello".into()], cx));
        let send = cx.foreground_executor().spawn(send);
        cx.run_until_parked();

        let turn = Self {
            fake,
            model,
            acp_thread,
            thread,
            session_id,
            database,
        };
        (turn, send)
    }

    async fn saved_thread(&self) -> DbThread {
        self.database
            .load_thread(self.session_id.clone())
            .await
            .unwrap()
            .unwrap()
    }

    async fn saved_markdown(&self) -> String {
        crate::thread::messages_to_markdown(&self.saved_thread().await.messages)
    }

    /// Providers like Anthropic report usage before streaming any content.
    fn send_start_message_with_usage(&self, input_tokens: u64) {
        self.fake.send_last_event(
            &self.model,
            LanguageModelCompletionEvent::StartMessage {
                message_id: "message".into(),
            },
        );
        self.fake.send_last_event(
            &self.model,
            LanguageModelCompletionEvent::UsageUpdate(language_model::TokenUsage {
                input_tokens,
                ..Default::default()
            }),
        );
    }
}
