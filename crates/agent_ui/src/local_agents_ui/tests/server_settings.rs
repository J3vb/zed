use super::*;

pub(in super::super) fn user_server_settings(cx: &mut VisualTestContext) -> LlamaCppServerSettings {
    cx.run_until_parked();
    cx.update(|_, cx| LlamaCppLanguageModelProvider::settings(cx).server.clone())
}

pub(in super::super) async fn stored_key(url: &str, cx: &mut VisualTestContext) -> Option<String> {
    let credentials = cx.update(|_, cx| zed_credentials_provider::global(cx));
    let url = url.to_string();
    let stored = cx
        .spawn(async move |cx| credentials.read_credentials(&url, &cx).await)
        .await
        .expect("credentials");
    stored.map(|(_, key)| String::from_utf8(key).expect("text"))
}

/// Lets writes to the settings file reach the settings.
pub(in super::super) async fn use_settings_file(cx: &mut TestAppContext) {
    let fs = fs::FakeFs::new(cx.executor());
    fs.create_dir(paths::config_dir()).await.expect("folder");
    fs.insert_file(paths::settings_file(), b"{}".to_vec()).await;
    cx.update(|cx| {
        <dyn fs::Fs>::set_global(fs.clone(), cx);
        let (mut changes, watcher) = settings::watch_config_file(
            cx.background_executor(),
            fs,
            paths::settings_file().clone(),
        );
        cx.spawn(async move |cx| {
            let _watcher = watcher;
            while let Some(content) = futures::StreamExt::next(&mut changes).await {
                cx.update_global(|store: &mut SettingsStore, cx| {
                    store.set_user_settings(&content, cx).result().ok();
                });
            }
        })
        .detach();
    });
}

#[gpui::test]
async fn offers_to_install_llama_cpp(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        offline: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    assert!(!tree(cx).contains("install-local-engine"));
    page.update(cx, |page, cx| {
        page.store.update(cx, |store, cx| {
            store.set_program(ProgramSource::Missing);
            cx.notify();
        })
    });
    let shown = tree(cx);
    assert!(shown.contains("install-local-engine"), "{shown}");
    assert!(!shown.contains("start-local-engine"), "{shown}");
    page.update(cx, |page, cx| {
        page.tab = Tab::Server;
        cx.notify();
    });
    let shown = tree(cx);
    assert!(shown.contains("install-local-engine"), "{shown}");
    assert!(!shown.contains("start-local-server"), "{shown}");
}

#[gpui::test]
async fn shows_install_progress_and_cancel_on_both_tabs(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        offline: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    let progress = Arc::new(crate::local_engine_install::InstallProgress::default());
    progress
        .file_count
        .store(2, std::sync::atomic::Ordering::Relaxed);
    progress
        .file_index
        .store(1, std::sync::atomic::Ordering::Relaxed);
    progress
        .received
        .store(50_000_000, std::sync::atomic::Ordering::Relaxed);
    progress
        .total
        .store(100_000_000, std::sync::atomic::Ordering::Relaxed);
    page.update(cx, |page, cx| {
        page.store.update(cx, |store, cx| {
            store.set_program(ProgramSource::Missing);
            store.set_installing(progress, cx);
        })
    });
    let shown = tree(cx);
    assert!(shown.contains("cancel-local-engine-install"), "{shown}");

    page.update(cx, |page, cx| {
        page.tab = Tab::Server;
        cx.notify();
    });
    let shown = tree(cx);
    assert!(shown.contains("cancel-local-engine-install"), "{shown}");

    page.update(cx, |page, cx| {
        page.store.update(cx, |store, cx| store.cancel_install(cx))
    });
    let shown = tree(cx);
    assert!(shown.contains("install-local-engine"), "{shown}");
    assert!(!shown.contains("cancel-local-engine-install"), "{shown}");
    page.read_with(cx, |page, cx| {
        assert_eq!(page.store.read(cx).error(), None);
    });
}

#[test]
fn shows_gpu_memory_and_ram_separately() {
    let gib = 1024 * 1024 * 1024;
    let dedicated = Hardware {
        total_memory: 64 * gib,
        used_memory: 18 * gib,
        gpu: Some(crate::local_models::Gpu {
            name: "NVIDIA GeForce RTX 4080 SUPER".into(),
            memory: Some(16 * gib),
            used_memory: 3 * gib,
        }),
    };
    let (gpu_name, meters) = memory_meters(&dedicated);
    assert_eq!(gpu_name.as_deref(), Some("NVIDIA GeForce RTX 4080 SUPER"));
    assert_eq!(meters.len(), 2);
    assert_eq!(meters[0].id, "local-agents-gpu");
    assert_eq!(meters[0].label, "3 GB of 16 GB GPU memory in use");
    assert_eq!(meters[1].id, "local-agents-memory");
    assert_eq!(meters[1].label, "18 GB of 64 GB RAM in use");

    let shared = Hardware {
        total_memory: 128 * gib,
        used_memory: 20 * gib,
        gpu: Some(crate::local_models::Gpu {
            name: "NVIDIA N1X".into(),
            memory: None,
            used_memory: 0,
        }),
    };
    let (gpu_name, meters) = memory_meters(&shared);
    assert_eq!(gpu_name.as_deref(), Some("NVIDIA N1X"));
    assert_eq!(meters.len(), 1);
    assert_eq!(meters[0].id, "local-agents-memory");
    assert_eq!(meters[0].label, "20 GB of 128 GB shared memory in use");

    let cpu_only = Hardware {
        total_memory: 32 * gib,
        used_memory: 8 * gib,
        gpu: None,
    };
    let (gpu_name, meters) = memory_meters(&cpu_only);
    assert_eq!(gpu_name, None);
    assert_eq!(meters.len(), 1);
    assert_eq!(meters[0].id, "local-agents-memory");
    assert_eq!(meters[0].label, "8 GB of 32 GB RAM in use");
}

#[gpui::test]
async fn letting_other_computers_in_makes_a_key_first(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        offline: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    use_settings_file(cx).await;
    let _provider = cx.update(|_, cx| {
        LlamaCppLanguageModelProvider::new(
            cx.http_client(),
            zed_credentials_provider::global(cx),
            cx,
        )
    });
    page.update(cx, |page, cx| {
        page.tab = Tab::Server;
        cx.notify();
    });
    let shown = tree(cx);
    assert!(shown.contains("start-local-server"), "{shown}");
    assert!(!user_server_settings(cx).allow_network);

    let settings = page.read_with(cx, |page, _| page.server_settings.clone());
    settings.update(cx, |settings, cx| settings.set_allow_network(true, cx));
    assert!(user_server_settings(cx).allow_network);
    let key = stored_key("http://localhost:8080", cx).await.expect("key");
    assert_eq!(key.len(), 64);
    assert!(tree(cx).contains("copy-local-server-key"));

    // A new port keeps the key.
    settings.update(cx, |settings, cx| settings.use_this_computer(18080, cx));
    cx.run_until_parked();
    assert_eq!(
        page.read_with(cx, |page, cx| page.store.read(cx).api_url().clone()),
        "http://localhost:18080"
    );
    assert_eq!(stored_key("http://localhost:18080", cx).await, Some(key));
}

#[gpui::test]
async fn connecting_to_another_computer_keeps_keys_apart(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer::default()));
    let (page, cx) = open_page(&server, None, cx);
    use_settings_file(cx).await;
    page.update(cx, |page, cx| {
        page.store.update(cx, |store, cx| {
            store.connect_to("http://laptop:18080".into(), Some("other".into()), cx)
        })
    })
    .await
    .expect("connected");
    cx.run_until_parked();
    page.read_with(cx, |page, cx| {
        let store = page.store.read(cx);
        assert_eq!(store.api_url(), "http://laptop:18080");
        assert_eq!(store.api_key().as_deref(), Some("other"));
        assert!(!store.is_local());
    });
    assert_eq!(stored_key("http://localhost:8080", cx).await, None);
}

#[gpui::test]
async fn stores_options_per_model(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        models: vec![(MODEL.into(), "unloaded")],
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    use_settings_file(cx).await;
    page.update(cx, |page, cx| {
        page.open_settings.insert(MODEL.into());
        cx.notify();
    });
    assert!(tree(cx).contains("context-size-256K"));

    for (size, stored) in [(Some(262_144), 1), (None, 0)] {
        cx.update(|_, cx| {
            update_model_options(MODEL.into(), cx, move |options| options.context_size = size)
        });
        let models = user_server_settings(cx).models;
        assert_eq!(models.len(), stored);
        assert_eq!(
            models.get(MODEL).and_then(|options| options.context_size),
            size
        );
    }
}
