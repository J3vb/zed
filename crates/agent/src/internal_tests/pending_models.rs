use super::*;

async fn persist_thread_with_fake_corp_model(
    cx: &mut TestAppContext,
) -> (
    Entity<NativeAgent>,
    Rc<NativeAgentConnection>,
    Entity<Project>,
    acp_v2::SessionId,
    Arc<FakeLanguageModelProvider>,
) {
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {} })).await;
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent =
        cx.update(|cx| NativeAgent::new(thread_store.clone(), Templates::new(), fs.clone(), cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));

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

    let send = acp_thread.update(cx, |thread, cx| thread.send(vec!["Hello".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();
    provider.send_last_text(&model, "Response.");
    provider.end_last(&model);
    send.await.unwrap();
    cx.run_until_parked();

    drop(acp_thread);
    release_dropped_entities(cx);

    (agent, connection, project, session_id, provider)
}

fn unregister_fake_corp(cx: &mut TestAppContext) {
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry
                .unregister_provider(LanguageModelProviderId::from("fake-corp".to_string()), cx);
        });
    });
}

#[gpui::test]
async fn test_loaded_thread_resolves_model_when_provider_loads_late(cx: &mut TestAppContext) {
    init_test(cx);
    let (agent, _connection, project, session_id, provider) =
        persist_thread_with_fake_corp_model(cx).await;

    // Simulate a restart where the provider hasn't fetched its model list
    // yet, so the saved selection can't be resolved at load time.
    unregister_fake_corp(cx);

    let reloaded_acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    thread.read_with(cx, |thread, _| {
        assert!(
            thread.model().is_none(),
            "should not fall back to an unrelated model"
        );
    });

    // The original selection is persisted even while unresolved, so a save
    // during the window can't overwrite the user's choice with a fallback.
    let db_thread = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    let saved = db_thread.model.expect("selection should be persisted");
    assert_eq!(saved.provider, "fake-corp");
    assert_eq!(saved.model, "custom-model-id");

    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
        });
    });
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .model()
                .expect("model should resolve once provider loads")
                .id()
                .0
                .as_ref(),
            "custom-model-id"
        );
    });

    drop(reloaded_acp_thread);
}

#[gpui::test]
async fn test_explicit_model_selection_cancels_pending(cx: &mut TestAppContext) {
    init_test(cx);
    let (agent, connection, project, session_id, provider) =
        persist_thread_with_fake_corp_model(cx).await;

    unregister_fake_corp(cx);

    let reloaded_acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    let thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    thread.read_with(cx, |thread, _| {
        assert!(thread.model().is_none());
    });

    // The user explicitly picks a different, available model.
    let other_provider = Arc::new(FakeLanguageModelProvider::new(
        LanguageModelProviderId::from("other-corp".to_string()),
        LanguageModelProviderName::from("Other Corp".to_string()),
    ));
    other_provider.update_model("other-model-id", |model| {
        model.name = LanguageModelName::from("Other Model".to_string());
    });
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(other_provider, cx);
        });
    });
    cx.run_until_parked();

    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("other-corp/other-model-id"), cx))
        .await
        .unwrap();

    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.model().unwrap().id().0.as_ref(), "other-model-id");
    });

    // The original provider returning must not clobber the explicit choice.
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
        });
    });
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.model().unwrap().id().0.as_ref(),
            "other-model-id",
            "a late provider load must not override the explicit selection"
        );
    });

    drop(reloaded_acp_thread);
}

#[gpui::test]
async fn test_loaded_thread_can_continue_after_saved_model_is_removed(cx: &mut TestAppContext) {
    init_test(cx);
    let (agent, connection, project, session_id, original_provider) =
        persist_thread_with_fake_corp_model(cx).await;
    original_provider.forbid_requests();

    // The same provider now offers Luna but no longer offers the saved model.
    unregister_fake_corp(cx);
    let provider = Arc::new(FakeLanguageModelProvider::new(
        LanguageModelProviderId::from("fake-corp".to_string()),
        LanguageModelProviderName::from("Fake Corp".to_string()),
    ));
    let luna = provider.update_model("gpt-6-luna", |model| {
        model.name = LanguageModelName::from("GPT-6 Luna".to_string());
    });
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
        });
    });
    cx.run_until_parked();

    let reloaded_acp_thread = agent
        .update(cx, |agent, cx| {
            agent.open_thread(session_id.clone(), project.clone(), cx)
        })
        .await
        .unwrap();
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    thread.read_with(cx, |thread, _| {
        assert!(thread.model().is_none());
    });

    let selector = connection.model_selector(&session_id).unwrap();
    let models = cx.update(|cx| selector.list_models(cx)).await.unwrap();
    let acp_thread::AgentModelList::Grouped(models) = models else {
        panic!("Unexpected model group");
    };
    let luna_id = AgentModelId::new("fake-corp/gpt-6-luna");
    assert!(models.values().flatten().any(|model| model.id == luna_id));
    let removed_model_id = AgentModelId::new("fake-corp/custom-model-id");
    assert!(
        !models
            .values()
            .flatten()
            .any(|model| model.id == removed_model_id)
    );

    cx.update(|cx| selector.select_model(luna_id, cx))
        .await
        .unwrap();
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.model().unwrap().id(), luna.id());
    });

    let send =
        reloaded_acp_thread.update(cx, |thread, cx| thread.send(vec!["Continue.".into()], cx));
    let send = cx.foreground_executor().spawn(send);
    cx.run_until_parked();

    let requests = provider.pending_completions_for(&luna);
    let [request] = requests.as_slice() else {
        panic!("Expected one continuation request to Luna");
    };
    let history = request_texts_after_system(&request.messages);
    let mut history = history.iter();
    assert!(history.any(|message| message.contains("Hello")));
    assert!(history.any(|message| message == "Response."));
    assert!(history.any(|message| message.contains("Continue.")));

    provider.send_last_text(&luna, "Continued with Luna.");
    provider.end_last(&luna);
    send.await.unwrap();
    cx.run_until_parked();

    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(saved.model.unwrap().model, "gpt-6-luna");
    assert!(
        serde_json::to_string(&saved.messages)
            .unwrap()
            .contains("Continued with Luna.")
    );
}
