use super::*;

#[gpui::test]
async fn installs_starts_stops_and_removes_a_model(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer::default()));
    let (page, cx) = open_page(&server, None, cx);
    assert!(tree(cx).contains("install-local-model-acme/Tiny-1B-GGUF"));

    page.update(cx, |page, cx| {
        page.load_versions("acme/Tiny-1B-GGUF", true, cx)
    });
    assert!(tree(cx).contains("Cancel-local-model-"));

    server.lock().models[0].1 = "unloaded";
    cx.executor().advance_clock(Duration::from_secs(3));
    let shown = tree(cx);
    assert!(shown.contains("Start-local-model-"), "{shown}");
    assert!(shown.contains("remove-local-model-"));

    page.update(cx, |page, cx| page.run(ModelAction::Load, MODEL.into(), cx));
    assert!(tree(cx).contains("Stop-local-model-"));

    page.update(cx, |page, cx| {
        page.run(ModelAction::Unload, MODEL.into(), cx)
    });
    assert!(tree(cx).contains("Start-local-model-"));

    page.update_in(cx, |page, window, cx| {
        page.confirm_remove(MODEL.into(), window, cx)
    });
    cx.run_until_parked();
    assert!(cx.has_pending_prompt());
    assert_eq!(server.lock().models.len(), 1);
    cx.simulate_prompt_answer("Remove");
    assert!(tree(cx).contains("install-local-model-acme/Tiny-1B-GGUF"));

    let body = json!({ "model": MODEL });
    assert_eq!(
        server.lock().requests,
        [
            format!("POST /models {body}"),
            format!("POST /models/load {body}"),
            format!("POST /models/unload {body}"),
            "DELETE /models?model=acme%2FTiny-1B-GGUF%3AQ4_K_M ".to_string(),
        ]
    );
}

#[gpui::test]
async fn filters_by_installed_and_fit(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        models: vec![("local-only".into(), "unloaded")],
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, hardware(32), cx);
    cx.run_until_parked();
    for (filter, expected) in [
        (
            LocalFilter::All,
            &["local-only", "acme/Tiny-1B-GGUF", "acme/Huge-900B-GGUF"][..],
        ),
        (LocalFilter::Installed, &["local-only"]),
        (
            LocalFilter::NotInstalled,
            &["acme/Tiny-1B-GGUF", "acme/Huge-900B-GGUF"],
        ),
        (LocalFilter::Fits, &["acme/Tiny-1B-GGUF"]),
    ] {
        page.update(cx, |page, cx| {
            page.filter = filter;
            let rows = page.rows(cx);
            let shown = rows
                .iter()
                .map(|row| row.repository.as_str())
                .collect::<Vec<_>>();
            assert_eq!(shown, expected);
        });
    }
}

#[gpui::test]
async fn shows_why_an_action_failed(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        refuse_actions: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    page.update(cx, |page, cx| {
        page.run(ModelAction::Download, MODEL.into(), cx)
    });
    cx.run_until_parked();
    page.read_with(cx, |page, cx| {
        let error = page.store.read(cx).error().expect("error").clone();
        assert!(error.contains("no space left"), "{error}");
    });
}

#[gpui::test]
async fn explains_servers_that_cannot_switch_models(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        models: vec![("fixed".into(), "loaded")],
        single_model: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    cx.run_until_parked();
    page.read_with(cx, |page, cx| {
        assert!(matches!(
            page.store.read(cx).engine(),
            EngineState::SingleModel(_)
        ));
    });

    server.lock().offline = true;
    page.update(cx, |page, cx| {
        page.store.update(cx, |store, cx| store.retry(cx))
    });
    let shown = tree(cx);
    assert!(shown.contains("start-local-engine"), "{shown}");
}

#[gpui::test]
async fn connects_once_the_api_key_is_entered(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        api_key: Some("secret"),
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    page.read_with(cx, |page, cx| {
        assert!(matches!(
            page.store.read(cx).engine(),
            EngineState::Offline(_)
        ));
    });

    let credentials = cx.update(|_, cx| zed_credentials_provider::global(cx));
    cx.spawn(async move |cx| {
        credentials
            .write_credentials("http://localhost:8080", "Bearer", b"secret", &cx)
            .await
    })
    .await
    .expect("stored key");
    cx.update(|_, cx| {
        LanguageModelRegistry::global(cx).update(cx, |_, cx| {
            cx.emit(language_model::Event::ProviderStateChanged(
                language_models::provider::llama_cpp::PROVIDER_ID,
            ))
        })
    });
    cx.run_until_parked();
    page.read_with(cx, |page, cx| {
        assert!(matches!(
            page.store.read(cx).engine(),
            EngineState::Router(_)
        ));
    });
}

#[gpui::test]
async fn opens_as_full_area_page_when_enabled(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer::default()));
    // A known CPU-only machine keeps nvidia-smi subprocesses off the GPUI test scheduler.
    let (_, cx) = open_page(&server, hardware(32), cx);
    let fs = fs::FakeFs::new(cx.executor());
    cx.update(|_, cx| <dyn fs::Fs>::set_global(fs.clone(), cx));
    let project = project::Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.enable_full_area::<crate::AgentPanel>(cx);
        LocalAgentsPage::open_in_workspace(workspace, window, cx);
    });
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.page::<LocalAgentsPage>().is_some());
        assert_eq!(workspace.active_pane().read(cx).items_len(), 0);
    });
}

#[test]
fn model_ids_split_into_repository_and_tag() {
    assert_eq!(repository_of(MODEL), "acme/Tiny-1B-GGUF");
    assert_eq!(tag_of(MODEL), Some("Q4_K_M"));
    for other in [
        r"C:\models\a.gguf",
        "/models/a.gguf",
        "../models/a.gguf",
        "alias",
    ] {
        assert_eq!(repository_of(other), other);
        assert_eq!(tag_of(other), None);
        assert!(!is_hub_repository(other), "{other}");
    }
}
