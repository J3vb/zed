use super::*;

#[gpui::test]
async fn test_releasing_thread_releases_subagent_sessions_and_project(cx: &mut TestAppContext) {
    init_test(cx);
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
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let warmup_project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    drop(warmup_project);
    release_dropped_entities(cx);

    let leak_snapshot = cx.update(|cx| cx.leak_detector_snapshot());
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let weak_project = project.downgrade();

    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let environment = NativeThreadEnvironment {
        agent: agent.downgrade(),
        thread: thread.downgrade(),
        acp_thread: acp_thread.downgrade(),
    };

    let first_subagent = cx
        .update(|cx| environment.create_subagent_thread("first".to_string(), None, cx))
        .unwrap();
    let second_subagent = cx
        .update(|cx| environment.create_subagent_thread("second".to_string(), None, cx))
        .unwrap();
    cx.run_until_parked();

    let session_ids = agent.read_with(cx, |agent, _| {
        let mut ids = agent
            .sessions
            .keys()
            .map(ToString::to_string)
            .collect::<Vec<_>>();
        ids.sort();
        ids
    });
    let mut expected_ids = vec![
        session_id.to_string(),
        first_subagent.id().to_string(),
        second_subagent.id().to_string(),
    ];
    expected_ids.sort();
    assert_eq!(session_ids, expected_ids);

    drop(first_subagent);
    drop(second_subagent);
    drop(environment);
    drop(thread);
    drop(acp_thread);
    drop(project);
    release_dropped_entities(cx);

    cx.update(|cx| cx.assert_no_new_leaks(&leak_snapshot));
    let (session_count, project_count) =
        agent.read_with(cx, |agent, _| (agent.sessions.len(), agent.projects.len()));
    assert_eq!(session_count, 0);
    assert_eq!(project_count, 0);
    assert!(weak_project.upgrade().is_none());
}

#[gpui::test]
async fn test_only_created_subagents_are_registered_with_the_parent(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let new_session = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("")]), cx)
        })
    };
    let parent = new_session(cx).await.unwrap();
    let unrelated = new_session(cx).await.unwrap();
    let parent_session_id = parent.read_with(cx, |thread, _| thread.session_id().clone());
    let unrelated_session_id = unrelated.read_with(cx, |thread, _| thread.session_id().clone());
    let environment = NativeThreadEnvironment {
        agent: agent.downgrade(),
        thread: cx
            .update(|cx| native_thread_for_session(&agent, &parent_session_id, cx))
            .downgrade(),
        acp_thread: parent.downgrade(),
    };

    let child = cx
        .update(|cx| environment.create_subagent_thread("child".to_string(), None, cx))
        .unwrap();
    cx.update(|cx| environment.resume_subagent_thread(child.id(), cx))
        .expect("resume the child");
    // Resuming a session the parent did not create, including itself, must not make
    // the parent own it: that would be a reference cycle or a self-update.
    cx.update(|cx| environment.resume_subagent_thread(unrelated_session_id, cx))
        .expect("resume an unrelated live session");
    cx.update(|cx| environment.resume_subagent_thread(parent_session_id, cx))
        .expect("resume the parent's own session");

    parent.read_with(cx, |parent, cx| {
        assert_eq!(
            parent
                .subagents()
                .map(|subagent| subagent.read(cx).session_id().clone())
                .collect::<Vec<_>>(),
            [child.id()]
        );
    });
}

#[gpui::test]
async fn test_thread_summary_releases_loaded_session(cx: &mut TestAppContext) {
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
    let summary_model = fake.model("summary");
    thread.update(cx, |thread, cx| {
        thread.set_model(model.clone(), cx);
        thread.set_summarization_model(Some(summary_model.clone()), cx);
    });

    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    let request = fake.pending_completions_for(&model).pop().unwrap();
    fake.send_text(&model, &request, "world");
    fake.end_stream(&model, &request);
    send.await.unwrap();
    cx.run_until_parked();

    let summary = agent.update(cx, |agent, cx| {
        agent.thread_summary(session_id.clone(), project.clone(), cx)
    });
    cx.run_until_parked();

    let summary_request = fake.pending_completions_for(&summary_model).pop().unwrap();
    fake.send_text(&summary_model, &summary_request, "summary");
    fake.end_stream(&summary_model, &summary_request);

    assert_eq!(summary.await.unwrap(), "summary");
    cx.run_until_parked();

    agent.read_with(cx, |agent, _| {
        assert!(
            agent.sessions.contains_key(&session_id),
            "thread_summary should not close the active session"
        );
    });

    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);

    agent.read_with(cx, |agent, _| {
        assert!(
            agent.sessions.is_empty(),
            "dropping the active session after thread_summary should unload it"
        );
    });
}

#[gpui::test]
async fn test_loaded_sessions_keep_state_until_last_close(cx: &mut TestAppContext) {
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

    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);
    agent.read_with(cx, |agent, _| {
        assert!(agent.sessions.is_empty());
    });

    let first_loaded_thread = cx.update(|cx| {
        connection.clone().load_session(
            session_id.clone(),
            project.clone(),
            PathList::new(&[Path::new("")]),
            None,
            cx,
        )
    });
    let second_loaded_thread = cx.update(|cx| {
        connection.clone().load_session(
            session_id.clone(),
            project.clone(),
            PathList::new(&[Path::new("")]),
            None,
            cx,
        )
    });

    let first_loaded_thread = first_loaded_thread.await.unwrap();
    let second_loaded_thread = second_loaded_thread.await.unwrap();

    cx.run_until_parked();

    assert_eq!(
        first_loaded_thread.entity_id(),
        second_loaded_thread.entity_id(),
        "concurrent loads for the same session should share one AcpThread"
    );

    drop(first_loaded_thread);
    release_dropped_entities(cx);

    agent.read_with(cx, |agent, _| {
        assert!(
            agent.sessions.contains_key(&session_id),
            "dropping one loaded handle should not drop shared session state"
        );
    });

    let follow_up = second_loaded_thread.update(cx, |thread, cx| {
        thread.send(vec!["still there?".into()], cx)
    });
    let follow_up = cx.foreground_executor().spawn(follow_up);
    cx.run_until_parked();

    fake.send_last_text(&model, "yes");
    fake.end_last(&model);
    follow_up.await.unwrap();
    cx.run_until_parked();

    second_loaded_thread.read_with(cx, |thread, cx| {
        assert_eq!(
            thread.to_markdown(cx),
            formatdoc! {"
                    ## User

                    hello

                    ## Assistant

                    world

                    ## User

                    still there?

                    ## Assistant

                    yes

                "}
        );
    });

    drop(second_loaded_thread);
    release_dropped_entities(cx);

    agent.read_with(cx, |agent, _| {
        assert!(agent.sessions.is_empty());
    });
}
