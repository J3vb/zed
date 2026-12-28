use super::*;

#[gpui::test]
async fn test_save_load_thread(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/",
        json!({
            "a": {
                "b.md": "Lorem"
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

    // Ensure empty threads are not saved, even if they get mutated.
    let model = fake.model("fake");
    let summary_model = fake.model("summary");
    thread.update(cx, |thread, cx| {
        thread.set_model(model.clone(), cx);
        thread.set_summarization_model(Some(summary_model.clone()), cx);
    });
    cx.run_until_parked();
    assert_eq!(thread_entries(&thread_store, cx), vec![]);

    let prompt = vec![
        acp_v2::ContentBlock::Text(acp_v2::TextContent::new("What does ").meta(
            acp_v2::Meta::from_iter([("source".into(), json!({"nested": [null, "retained"]}))]),
        )),
        acp_v2::ContentBlock::ResourceLink(
            acp_v2::ResourceLink::new(
                "b.md",
                MentionUri::File {
                    abs_path: path!("/a/b.md").into(),
                }
                .to_uri()
                .to_string(),
            )
            .icons(vec![acp_v2::Icon::new("https://example.com/file.svg")])
            .annotations(
                acp_v2::Annotations::new()
                    .audience(vec![acp_v2::Role::Other("_future-audience".into())]),
            ),
        ),
        " mean?".into(),
    ];
    let send = acp_thread.update(cx, |thread, cx| thread.send(prompt.clone(), cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    let request = fake.pending_completions_for(&model).pop().unwrap();
    let request_text = request_texts_after_system(&request.messages).join("\n");
    assert!(request_text.contains("What does "));
    assert!(request_text.contains("b.md"));
    assert!(request_text.contains(" mean?"));
    fake.send_text(&model, &request, "Lorem.");
    fake.send_event(
        &model,
        &request,
        LanguageModelCompletionEvent::UsageUpdate(language_model::TokenUsage {
            input_tokens: 150,
            output_tokens: 75,
            ..Default::default()
        }),
    );
    fake.end_stream(&model, &request);
    cx.run_until_parked();
    let summary_request = fake.pending_completions_for(&summary_model).pop().unwrap();
    fake.send_text(
        &summary_model,
        &summary_request,
        format!("Explaining {}", path!("/a/b.md")),
    );
    fake.end_stream(&summary_model, &summary_request);

    send.await.unwrap();
    acp_thread.read_with(cx, |thread, _| {
        let Some(acp_thread::AgentThreadEntry::UserMessage(message)) = thread.entries().first()
        else {
            panic!("native prompt should retain its source");
        };
        assert_eq!(message.content.source_blocks(), prompt.as_slice());
    });
    let uri = MentionUri::File {
        abs_path: path!("/a/b.md").into(),
    }
    .to_uri();
    acp_thread.read_with(cx, |thread, cx| {
        assert_eq!(
            thread.to_markdown(cx),
            formatdoc! {"
                    ## User

                    What does [@b.md]({uri}) mean?

                    ## Assistant

                    Lorem.

                "}
        )
    });

    cx.run_until_parked();

    // Set a draft prompt with rich content blocks and scroll position
    // AFTER run_until_parked, so the only save that captures these
    // changes is the one performed by close_session itself.
    let draft_blocks = vec![
        acp_v2::ContentBlock::Text(acp_v2::TextContent::new("Check out ")),
        acp_v2::ContentBlock::ResourceLink(acp_v2::ResourceLink::new("b.md", uri.to_string())),
        acp_v2::ContentBlock::Text(acp_v2::TextContent::new(" please")),
    ];
    acp_thread.update(cx, |thread, cx| {
        thread.set_draft_prompt(Some(draft_blocks.clone()), cx);
    });
    thread.update(cx, |thread, _cx| {
        thread.set_ui_scroll_position(Some(gpui::ListOffset {
            item_ix: 5,
            offset_in_item: gpui::px(12.5),
        }));
    });

    // Close the session so it can be reloaded from disk.
    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);
    agent.read_with(cx, |agent, _| {
        assert_eq!(agent.sessions.keys().cloned().collect::<Vec<_>>(), []);
    });

    // Ensure the thread can be reloaded from disk.
    assert_eq!(
        thread_entries(&thread_store, cx),
        vec![(
            session_id.clone(),
            format!("Explaining {}", path!("/a/b.md"))
        )]
    );
    let acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    acp_thread.read_with(cx, |thread, cx| {
        assert_eq!(
            thread.to_markdown(cx),
            formatdoc! {"
                    ## User

                    What does [@b.md]({uri}) mean?

                    ## Assistant

                    Lorem.

                "}
        )
    });

    // Ensure the draft prompt with rich content blocks survived the round-trip.
    acp_thread.read_with(cx, |thread, _| {
        assert_eq!(thread.draft_prompt(), Some(draft_blocks.as_slice()));
    });

    // Ensure token usage survived the round-trip.
    acp_thread.read_with(cx, |thread, _| {
        let usage = thread
            .token_usage()
            .expect("token usage should be restored after reload");
        assert_eq!(usage.input_tokens, 150);
        assert_eq!(usage.output_tokens, 75);
    });

    // Ensure scroll position survived the round-trip.
    acp_thread.read_with(cx, |thread, _| {
        let scroll = thread
            .ui_scroll_position()
            .expect("scroll position should be restored after reload");
        assert_eq!(scroll.item_ix, 5);
        assert_eq!(scroll.offset_in_item, gpui::px(12.5));
    });
}

#[gpui::test]
async fn test_releasing_session_saves_thread(cx: &mut TestAppContext) {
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

    // Send a message so the thread is non-empty (empty threads aren't saved).
    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    fake.send_last_text(&model, "world");
    fake.end_last(&model);
    send.await.unwrap();
    cx.run_until_parked();

    // Set a draft prompt WITHOUT calling run_until_parked afterwards.
    // This means no observe-triggered save has run for this change.
    // The only way this data gets persisted is if close_session
    // itself performs the save.
    let draft_blocks = vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
        "unsaved draft",
    ))];
    acp_thread.update(cx, |thread, cx| {
        thread.set_draft_prompt(Some(draft_blocks.clone()), cx);
    });

    // Close the session immediately — no run_until_parked in between.
    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);
    agent.read_with(cx, |agent, _| {
        assert!(agent.sessions.is_empty());
    });

    // Reopen and verify the draft prompt was saved.
    let reloaded = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    reloaded.read_with(cx, |thread, _| {
        assert_eq!(
            thread.draft_prompt(),
            Some(draft_blocks.as_slice()),
            "releasing the session must save the thread; draft prompt was lost"
        );
    });
}

#[gpui::test]
async fn test_rapid_title_changes_do_not_loop(cx: &mut TestAppContext) {
    // Regression test: rapid title changes must not cause a propagation loop
    // between Thread and AcpThread via handle_thread_title_updated.
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [], cx).await;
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

    let title_updated_count = Rc::new(std::cell::RefCell::new(0usize));
    cx.update(|cx| {
        let count = title_updated_count.clone();
        cx.subscribe(
            &thread,
            move |_entity: Entity<Thread>, _event: &TitleUpdated, _cx: &mut App| {
                let new_count = {
                    let mut count = count.borrow_mut();
                    *count += 1;
                    *count
                };
                assert!(
                    new_count <= 2,
                    "TitleUpdated fired {new_count} times; \
                         title updates are looping"
                );
            },
        )
        .detach();
    });

    thread.update(cx, |thread, cx| thread.set_title("first".into(), cx));
    thread.update(cx, |thread, cx| thread.set_title("second".into(), cx));

    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.title(), Some("second".into()));
    });
    acp_thread.read_with(cx, |acp_thread, _| {
        assert_eq!(acp_thread.title(), Some("second".into()));
    });

    assert_eq!(*title_updated_count.borrow(), 2);
}
