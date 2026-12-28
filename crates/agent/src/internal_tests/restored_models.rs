use super::*;

#[gpui::test]
async fn test_summarization_model_survives_transient_registry_clearing(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [], cx).await;

    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));

    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());

    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });

    thread.read_with(cx, |thread, _| {
        assert!(
            thread.summarization_model().is_some(),
            "session should have a summarization model from the test registry"
        );
    });

    // Simulate what happens during a provider blip:
    // update_active_language_model_from_settings calls set_default_model(None)
    // when it can't resolve the model, clearing all fallbacks.
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.set_default_model(None, cx);
        });
    });
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        assert!(
            thread.summarization_model().is_some(),
            "summarization model should survive a transient default model clearing"
        );
    });
}

#[gpui::test]
async fn test_loaded_thread_preserves_thinking_enabled(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));

    // Register a thinking model.
    let thinking_provider = Arc::new(FakeLanguageModelProvider::new(
        LanguageModelProviderId::from("fake-corp".to_string()),
        LanguageModelProviderName::from("Fake Corp".to_string()),
    ));
    let thinking_model = thinking_provider.update_model("fake-thinking", |model| {
        model.name = LanguageModelName::from("Fake Thinking".to_string());
        model.supports_thinking = true;
    });
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(thinking_provider.clone(), cx);
        });
    });
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    // Create a thread and select the thinking model.
    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());

    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("fake-corp/fake-thinking"), cx))
        .await
        .unwrap();

    // Verify thinking is enabled after selecting the thinking model.
    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    thread.read_with(cx, |thread, _| {
        assert!(
            thread.thinking_enabled(),
            "thinking should be enabled after selecting thinking model"
        );
        assert!(!thread.is_thread_only());
    });
    cx.update(|cx| selector.mark_thread_only(cx));

    // Send a message so the thread gets persisted.
    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["Hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    thinking_provider.send_last_text(&thinking_model, "Response.");
    thinking_provider.end_last(&thinking_model);

    send.await.unwrap();
    cx.run_until_parked();

    // Close the session so it can be reloaded from disk.
    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);
    agent.read_with(cx, |agent, _| {
        assert!(agent.sessions.is_empty());
    });

    // Reload the thread and verify thinking_enabled is still true.
    let reloaded_acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    let reloaded_thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    reloaded_thread.read_with(cx, |thread, _| {
        assert!(
            thread.thinking_enabled(),
            "thinking_enabled should be preserved when reloading a thread with a thinking model"
        );
        assert!(thread.is_thread_only());
    });

    drop(reloaded_acp_thread);
}

#[gpui::test]
async fn test_loaded_thread_preserves_model(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));

    // Register a model where id() != name(), like real Anthropic models
    // (e.g. id="claude-sonnet-4-5-thinking-latest", name="Claude Sonnet 4.5 Thinking").
    let provider = Arc::new(FakeLanguageModelProvider::new(
        LanguageModelProviderId::from("fake-corp".to_string()),
        LanguageModelProviderName::from("Fake Corp".to_string()),
    ));
    let model = provider.update_model("custom-model-id", |model| {
        model.name = LanguageModelName::from("Custom Model Display Name".to_string());
    });
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
        });
    });
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    // Create a thread and select the model.
    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project.clone(), PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());

    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("fake-corp/custom-model-id"), cx))
        .await
        .unwrap();

    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.model().unwrap().id().0.as_ref(),
            "custom-model-id",
            "model should be set before persisting"
        );
    });

    // Send a message so the thread gets persisted.
    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["Hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    provider.send_last_text(&model, "Response.");
    provider.end_last(&model);

    send.await.unwrap();
    cx.run_until_parked();

    // Close the session so it can be reloaded from disk.
    drop(thread);
    drop(acp_thread);
    release_dropped_entities(cx);
    agent.read_with(cx, |agent, _| {
        assert!(agent.sessions.is_empty());
    });

    // Reload the thread and verify the model was preserved.
    let reloaded_acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    let reloaded_thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    reloaded_thread.read_with(cx, |thread, _| {
        let reloaded_model = thread
            .model()
            .expect("model should be present after reload");
        assert_eq!(
            reloaded_model.id().0.as_ref(),
            "custom-model-id",
            "reloaded thread should have the same model, not fall back to the default"
        );
    });

    drop(reloaded_acp_thread);
}
