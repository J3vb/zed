use super::*;

#[gpui::test]
async fn test_open_thread_can_continue_after_hosted_catalog_changes(cx: &mut TestAppContext) {
    use client::{Client, Credentials, RefreshLlmTokenListener, UserStore};
    use futures::AsyncReadExt as _;
    use http_client::{FakeHttpClient, Response};
    use language_models::provider::cloud::{CloudLanguageModelProvider, test_support};

    init_test(cx);
    let requests = Arc::new(parking_lot::Mutex::new(Vec::<serde_json::Value>::new()));
    let reject_claude = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let http = FakeHttpClient::create({
        let requests = requests.clone();
        let reject_claude = reject_claude.clone();
        move |mut request| {
            let requests = requests.clone();
            let reject_claude = reject_claude.clone();
            async move {
                let body = match request.uri().path() {
                    "/client/users/me" => {
                        let mut user = client::test::make_get_authenticated_user_response(
                            42,
                            "student".into(),
                        );
                        user.plan.plan = cloud_api_types::KnownOrUnknown::Known(
                            cloud_api_types::Plan::ZedStudent,
                        );
                        let organization_id = cloud_api_types::OrganizationId("org_student".into());
                        user.organizations.push(cloud_api_types::Organization {
                            id: organization_id.clone(),
                            name: "Student".into(),
                            is_personal: true,
                            ui_permissions: Default::default(),
                        });
                        user.default_organization_id = Some(organization_id);
                        serde_json::to_string(&user)?
                    }
                    "/client/llm_tokens" => json!({"token": "test-token"}).to_string(),
                    "/models" => json!({
                        "models": [],
                        "default_model": null,
                        "default_fast_model": null,
                        "recommended_models": [],
                    })
                    .to_string(),
                    "/completions" => {
                        let mut body = String::new();
                        request.body_mut().read_to_string(&mut body).await?;
                        let request: serde_json::Value = serde_json::from_str(&body)?;
                        let anthropic = request["model"] == "claude-opus-4-6";
                        requests.lock().push(request);
                        if anthropic && reject_claude.load(std::sync::atomic::Ordering::SeqCst) {
                            return Ok(Response::builder().status(403).body(
                                json!({"error": "This model is not available on your plan"})
                                    .to_string()
                                    .into(),
                            )?);
                        }
                        if anthropic {
                            [
                                    json!({"type": "message_start", "message": {"id": "msg_test", "type": "message", "role": "assistant", "content": [], "model": "claude-opus-4-6", "stop_reason": null, "stop_sequence": null, "usage": {"input_tokens": 10, "output_tokens": 0}}}),
                                    json!({"type": "content_block_start", "index": 0, "content_block": {"type": "text", "text": ""}}),
                                    json!({"type": "content_block_delta", "index": 0, "delta": {"type": "text_delta", "text": "Response."}}),
                                    json!({"type": "content_block_stop", "index": 0}),
                                    json!({"type": "message_delta", "delta": {"stop_reason": "end_turn", "stop_sequence": null}, "usage": {"output_tokens": 1}}),
                                    json!({"type": "message_stop"}),
                                ].into_iter().map(|event| format!("{}\n", json!({"event": event})))
                                    .chain(std::iter::once(format!("{}\n", json!({"status": "stream_ended"}))))
                                    .collect()
                        } else {
                            format!(
                                "{}\n{}\n{}\n",
                                json!({"event": {"type": "response.output_text.delta", "item_id": "msg_luna", "output_index": 0, "delta": "Continued with Luna."}}),
                                json!({"event": {"type": "response.completed", "response": {"id": "resp_luna", "status": "completed", "output": []}}}),
                                json!({"status": "stream_ended"}),
                            )
                        }
                    }
                    "/count_tokens" => json!({"tokens": 10}).to_string(),
                    _ => {
                        return Ok(Response::builder().status(404).body("not mocked".into())?);
                    }
                };
                Ok(Response::builder()
                    .status(200)
                    .header(
                        cloud_llm_client::SERVER_SUPPORTS_STATUS_MESSAGES_HEADER_NAME,
                        "true",
                    )
                    .body(body.into())?)
            }
        }
    });
    let (client, provider) = cx.update(|cx| {
        cx.set_global(::db::AppDatabase::test_new());
        gpui_tokio::init(cx);
        let client = Client::new(Arc::new(clock::FakeSystemClock::new()), http, cx);
        client.override_authenticate(|cx| {
            cx.spawn(async |_| {
                Ok(Credentials {
                    user_id: 42,
                    access_token: "test".into(),
                })
            })
        });
        let users = cx.new(|cx| UserStore::new(client.clone(), cx));
        RefreshLlmTokenListener::register(client.clone(), users.clone(), cx);
        let provider = Arc::new(CloudLanguageModelProvider::new(users, client.clone(), cx));
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
        });
        (client, provider)
    });
    cx.update(|cx| cx.spawn(async move |cx| client.sign_in(false, cx).await))
        .await
        .unwrap();
    cx.run_until_parked();
    assert!(cx.read(|cx| provider.is_authenticated(cx)));

    let config = |id: &str| cloud_llm_client::LanguageModel {
        provider: if id == "claude-opus-4-6" {
            cloud_llm_client::LanguageModelProvider::Anthropic
        } else {
            cloud_llm_client::LanguageModelProvider::OpenAi
        },
        id: cloud_llm_client::LanguageModelId(id.into()),
        display_name: id.into(),
        is_latest: true,
        max_token_count: 200_000,
        max_token_count_in_max_mode: None,
        max_output_tokens: 8_192,
        supports_tools: true,
        supports_images: false,
        supports_thinking: false,
        supports_disabling_thinking: false,
        supports_fast_mode: false,
        supports_server_side_compaction: false,
        supported_effort_levels: Vec::new(),
        supports_streaming_tools: false,
        supports_parallel_tool_calls: false,
        is_disabled: false,
        disabled_reason: None,
    };
    let catalog = |id: &str| cloud_llm_client::ListModelsResponse {
        models: vec![config(id)],
        default_model: Some(cloud_llm_client::LanguageModelId(id.into())),
        default_fast_model: Some(cloud_llm_client::LanguageModelId(id.into())),
        recommended_models: Vec::new(),
    };
    let mut initial_catalog = catalog("claude-opus-4-6");
    initial_catalog.models.push(config("gpt-6-luna"));
    cx.update(|cx| test_support::update_models(&provider, initial_catalog, cx));
    cx.run_until_parked();

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/", json!({"a": {}})).await;
    let project = Project::test(fs.clone(), [path!("/a").as_ref()], cx).await;
    let store = cx.new(ThreadStore::new);
    let agent = cx.update(|cx| NativeAgent::new(store, Templates::new(), fs, cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let acp_thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new("/a")]), cx)
        })
        .await
        .unwrap();
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let selector = connection.model_selector(&session_id).unwrap();
    cx.update(|cx| selector.select_model(AgentModelId::new("zed.dev/claude-opus-4-6"), cx))
        .await
        .unwrap();
    let profile_id = agent_settings::AgentProfileId("saved-claude".into());
    cx.update(|cx| {
        let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
        let mut profile = settings.profiles.values().next().unwrap().clone();
        profile.default_model = Some(LanguageModelSelection {
            provider: "zed.dev".to_string().into(),
            model: "claude-opus-4-6".into(),
            enable_thinking: false,
            effort: None,
            speed: None,
        });
        settings.profiles.insert(profile_id.clone(), profile);
        agent_settings::AgentSettings::override_global(settings, cx);
    });
    thread.update(cx, |thread, cx| thread.set_profile(profile_id.clone(), cx));
    acp_thread
        .update(cx, |thread, cx| thread.send(vec!["Hello".into()], cx))
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(requests.lock().len(), 1);
    assert!(!acp_thread.read_with(cx, |thread, _| thread.had_error()));

    // A plain access rejection does not itself update the allowed-model list.
    reject_claude.store(true, std::sync::atomic::Ordering::SeqCst);
    acp_thread
        .update(cx, |thread, cx| {
            thread.send(vec!["Before catalog refresh".into()], cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert!(acp_thread.read_with(cx, |thread, _| thread.had_error()));
    assert_eq!(requests.lock().len(), 2, "ordinary 403 must not retry");
    assert!(cx.read(|cx| {
        provider
            .provided_models(cx)
            .iter()
            .any(|model| model.id().0.as_ref() == "claude-opus-4-6")
    }));

    // Exercise the observable cloud-provider path without closing the session.
    cx.update(|cx| test_support::update_models(&provider, catalog("gpt-6-luna"), cx));
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.model().unwrap().id().0.as_ref(), "claude-opus-4-6");
    });
    acp_thread
        .update(cx, |thread, cx| {
            thread.send(vec!["Try old model".into()], cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert!(acp_thread.read_with(cx, |thread, _| thread.had_error()));
    assert_eq!(
        requests.lock().len(),
        2,
        "removed model must not reach HTTP"
    );

    let acp_thread::AgentModelList::Grouped(models) =
        cx.update(|cx| selector.list_models(cx)).await.unwrap()
    else {
        panic!("Expected grouped models");
    };
    assert!(
        models
            .values()
            .flatten()
            .any(|model| model.id.as_ref() == "zed.dev/gpt-6-luna")
    );
    assert!(
        !models
            .values()
            .flatten()
            .any(|model| model.id.as_ref() == "zed.dev/claude-opus-4-6")
    );
    cx.update(|cx| selector.select_model(AgentModelId::new("zed.dev/gpt-6-luna"), cx))
        .await
        .unwrap();
    thread.update(cx, |thread, cx| {
        thread.set_profile(agent_settings::AgentProfileId::default(), cx);
        thread.set_profile(profile_id, cx);
        assert_eq!(thread.model().unwrap().id().0.as_ref(), "gpt-6-luna");
    });
    acp_thread
        .update(cx, |thread, cx| thread.send(vec!["Continue".into()], cx))
        .await
        .unwrap();
    cx.run_until_parked();
    assert!(!acp_thread.read_with(cx, |thread, _| thread.had_error()));
    {
        let requests = requests.lock();
        assert_eq!(requests.len(), 3);
        let continuation = requests.last().unwrap();
        assert_eq!(continuation["model"], "gpt-6-luna");
        let history = continuation["provider_request"]["input"].to_string();
        assert!(history.contains("Hello"));
        assert!(history.contains("Response."));
        assert!(history.contains("Continue"));
        assert!(history.find("Hello").unwrap() < history.find("Response.").unwrap());
        assert!(history.find("Response.").unwrap() < history.find("Continue").unwrap());
    }
    assert_eq!(
        thread
            .read_with(cx, |thread, _| thread.model().unwrap().id().0)
            .as_ref(),
        "gpt-6-luna"
    );
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(saved.model.unwrap().model, "gpt-6-luna");
    assert!(
        serde_json::to_string(&saved.messages)
            .unwrap()
            .contains("Continued with Luna.")
    );
}
