use super::*;

#[gpui::test]
async fn test_explicit_subagent_model_preserves_configured_settings(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/test"), json!({})).await;
    let project = Project::test(fs.clone(), [path!("/test").as_ref()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs, cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let provider = Arc::new(FakeLanguageModelProvider::new(
        LanguageModelProviderId::from("fake-corp".to_string()),
        LanguageModelProviderName::from("Fake Corp".to_string()),
    ));
    let model = provider.update_model("subagent-model", |model| {
        model.name = LanguageModelName::from("Subagent Model".to_string());
        model.supports_thinking = true;
    });
    cx.update(|cx| {
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider, cx);
        });
    });
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    let mut settings = cx.update(|cx| agent_settings::AgentSettings::get_global(cx).clone());
    settings.subagent_model = Some(LanguageModelSelection {
        provider: LanguageModelProviderSetting("fake-corp".to_string()),
        model: "subagent-model".to_string(),
        enable_thinking: true,
        effort: Some("high".to_string()),
        speed: Some(Speed::Fast),
    });
    cx.update(|cx| agent_settings::AgentSettings::override_global(settings, cx));

    let acp_thread = cx
        .update(|cx| connection.new_session(project, PathList::new(&[Path::new("/test")]), cx))
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let parent_thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&session_id).unwrap().thread.clone()
    });
    let environment = NativeThreadEnvironment {
        agent: agent.downgrade(),
        thread: parent_thread.downgrade(),
        acp_thread: acp_thread.downgrade(),
    };

    let handle = cx
        .update(|cx| {
            environment.create_subagent_thread(
                "subagent".to_string(),
                Some(AgentModelId::from("fake-corp/subagent-model".to_string())),
                cx,
            )
        })
        .unwrap();
    let subagent_thread = agent.read_with(cx, |agent, _| {
        agent.sessions.get(&handle.id()).unwrap().thread.clone()
    });
    subagent_thread.read_with(cx, |thread, _| {
        assert_eq!(thread.model().map(|model| model.id()), Some(model.id()));
        assert!(thread.thinking_enabled());
        assert_eq!(thread.thinking_effort(), Some(&"high".to_string()));
        // The fake model does not support fast mode, so the configured speed is
        // intentionally filtered while the model selection is applied.
        assert_eq!(thread.speed(), None);
    });
}

#[gpui::test]
async fn test_listing_models(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({ "a": {}  })).await;
    let project = Project::test(fs.clone(), [], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let connection = NativeAgentConnection(
        cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx)),
    );

    // Create a thread/session
    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/a")]),
                cx,
            )
        })
        .await
        .unwrap();

    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());

    let models = cx
        .update(|cx| {
            connection
                .model_selector(&session_id)
                .unwrap()
                .list_models(cx)
        })
        .await
        .unwrap();

    let acp_thread::AgentModelList::Grouped(models) = models else {
        panic!("Unexpected model group");
    };
    assert_eq!(
        models,
        IndexMap::from_iter([(
            AgentModelGroupName("Fake".into()),
            vec![AgentModelInfo {
                id: AgentModelId::new("fake/fake"),
                name: "Fake".into(),
                description: None,
                icon: Some(acp_thread::AgentModelIcon::Named(
                    ui::IconName::ZedAssistant
                )),
                is_latest: false,
                disabled: None,
                cost: None,
            }]
        )])
    );
}

#[gpui::test]
async fn test_model_selection_persists_to_settings(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.create_dir(paths::settings_file().parent().unwrap())
        .await
        .unwrap();
    fs.insert_file(
        paths::settings_file(),
        json!({
            "agent": {
                "default_model": {
                    "provider": "foo",
                    "model": "bar"
                }
            }
        })
        .to_string()
        .into_bytes(),
    )
    .await;
    let project = Project::test(fs.clone(), [], cx).await;

    let thread_store = cx.new(|cx| ThreadStore::new(cx));

    // Create the agent and connection
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));
    let connection = NativeAgentConnection(agent.clone());

    // Create a thread/session
    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/a")]),
                cx,
            )
        })
        .await
        .unwrap();

    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());

    // Select a model
    let selector = connection.model_selector(&session_id).unwrap();
    let model_id = AgentModelId::new("fake/fake");
    cx.update(|cx| selector.select_model(model_id.clone(), cx))
        .await
        .unwrap();

    // Verify the thread has the selected model
    agent.read_with(cx, |agent, _| {
        let session = agent.sessions.get(&session_id).unwrap();
        session.thread.read_with(cx, |thread, _| {
            assert_eq!(thread.model().unwrap().id().0, "fake");
        });
    });

    cx.run_until_parked();

    // Verify settings file was updated
    let settings_content = fs.load(paths::settings_file()).await.unwrap();
    let settings_json: serde_json::Value = serde_json::from_str(&settings_content).unwrap();

    // Check that the agent settings contain the selected model
    assert_eq!(
        settings_json["agent"]["default_model"]["model"],
        json!("fake")
    );
    assert_eq!(
        settings_json["agent"]["default_model"]["provider"],
        json!("fake")
    );

    // Register a thinking model and select it.
    cx.update(|cx| {
        let thinking_provider = Arc::new(FakeLanguageModelProvider::new(
            LanguageModelProviderId::from("fake-corp".to_string()),
            LanguageModelProviderName::from("Fake Corp".to_string()),
        ));
        thinking_provider.update_model("fake-thinking", |model| {
            model.name = LanguageModelName::from("Fake Thinking".to_string());
            model.supports_thinking = true;
        });
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(thinking_provider, cx);
        });
    });
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("fake-corp/fake-thinking"), cx))
        .await
        .unwrap();
    cx.run_until_parked();

    // Verify enable_thinking was written to settings as true.
    let settings_content = fs.load(paths::settings_file()).await.unwrap();
    let settings_json: serde_json::Value = serde_json::from_str(&settings_content).unwrap();
    assert_eq!(
        settings_json["agent"]["default_model"]["enable_thinking"],
        json!(true),
        "selecting a thinking model should persist enable_thinking: true to settings"
    );
}

#[gpui::test]
async fn test_thread_only_model_selection_leaves_pending_default_save_intact(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.create_dir(paths::settings_file().parent().unwrap())
        .await
        .unwrap();
    fs.insert_file(paths::settings_file(), b"{}".to_vec()).await;
    let project = Project::test(fs.clone(), [], cx).await;

    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));
    let connection = NativeAgentConnection(agent.clone());

    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/a")]),
                cx,
            )
        })
        .await
        .unwrap();
    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());

    cx.update(|cx| {
        let thinking_provider = Arc::new(FakeLanguageModelProvider::new(
            LanguageModelProviderId::from("fake-corp".to_string()),
            LanguageModelProviderName::from("Fake Corp".to_string()),
        ));
        thinking_provider.update_model("fake-thinking", |model| {
            model.name = LanguageModelName::from("Fake Thinking".to_string());
            model.supports_thinking = true;
        });
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(thinking_provider, cx);
        });
    });
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    // The settings write for the first selection only runs once the file
    // loads. Making the thread thread-only and switching away before then
    // must not save the second model or leak its options into the first.
    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| {
        selector
            .select_model(AgentModelId::new("fake-corp/fake-thinking"), cx)
            .detach_and_log_err(cx);
        selector.mark_thread_only(cx);
        selector
            .select_model(AgentModelId::new("fake/fake"), cx)
            .detach_and_log_err(cx);
    });
    cx.run_until_parked();

    agent.read_with(cx, |agent, _| {
        let session = agent.sessions.get(&session_id).unwrap();
        session.thread.read_with(cx, |thread, _| {
            assert_eq!(thread.model().unwrap().id().0, "fake");
            assert!(!thread.thinking_enabled());
        });
    });
    let settings_content = fs.load(paths::settings_file()).await.unwrap();
    let settings_json: serde_json::Value = serde_json::from_str(&settings_content).unwrap();
    assert_eq!(
        settings_json["agent"]["default_model"]["model"],
        json!("fake-thinking")
    );
    assert_eq!(
        settings_json["agent"]["default_model"]["enable_thinking"],
        json!(true)
    );
}

#[gpui::test]
async fn test_select_model_updates_thinking_enabled(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.create_dir(paths::settings_file().parent().unwrap())
        .await
        .unwrap();
    fs.insert_file(paths::settings_file(), b"{}".to_vec()).await;
    let project = Project::test(fs.clone(), [], cx).await;

    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs.clone(), cx));
    let connection = NativeAgentConnection(agent.clone());

    let acp_thread = cx
        .update(|cx| {
            Rc::new(connection.clone()).new_session(
                project.clone(),
                PathList::new(&[Path::new("/a")]),
                cx,
            )
        })
        .await
        .unwrap();
    let session_id = cx.update(|cx| acp_thread.read(cx).session_id().clone());

    // Register a second provider with a thinking model.
    cx.update(|cx| {
        let thinking_provider = Arc::new(FakeLanguageModelProvider::new(
            LanguageModelProviderId::from("fake-corp".to_string()),
            LanguageModelProviderName::from("Fake Corp".to_string()),
        ));
        thinking_provider.update_model("fake-thinking", |model| {
            model.name = LanguageModelName::from("Fake Thinking".to_string());
            model.supports_thinking = true;
        });
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(thinking_provider, cx);
        });
    });
    // Refresh the agent's model list so it picks up the new provider.
    agent.update(cx, |agent, cx| agent.models.refresh_list(cx));

    // Thread starts with thinking_enabled = false (the default).
    agent.read_with(cx, |agent, _| {
        let session = agent.sessions.get(&session_id).unwrap();
        session.thread.read_with(cx, |thread, _| {
            assert!(!thread.thinking_enabled(), "thinking defaults to false");
        });
    });

    // Select the thinking model via select_model.
    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("fake-corp/fake-thinking"), cx))
        .await
        .unwrap();

    // select_model should have enabled thinking based on the model's supports_thinking().
    agent.read_with(cx, |agent, _| {
        let session = agent.sessions.get(&session_id).unwrap();
        session.thread.read_with(cx, |thread, _| {
            assert!(
                thread.thinking_enabled(),
                "select_model should enable thinking when model supports it"
            );
        });
    });

    // Switch back to the non-thinking model.
    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("fake/fake"), cx))
        .await
        .unwrap();

    // select_model should have disabled thinking.
    agent.read_with(cx, |agent, _| {
        let session = agent.sessions.get(&session_id).unwrap();
        session.thread.read_with(cx, |thread, _| {
            assert!(
                !thread.thinking_enabled(),
                "select_model should disable thinking when model does not support it"
            );
        });
    });
}
