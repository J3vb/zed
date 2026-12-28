use super::*;

#[gpui::test]
fn test_llm_provider_authentication_and_settings_retry(cx: &mut gpui::TestAppContext) {
    let url = "https://settings-provider.example/v1";
    let credentials = Arc::new(FakeCredentialsProvider::default());
    let release = credentials.defer_read(url);
    let provider = cx.update(|cx| {
        register_settings(cx);
        let app_state = AppState::test(cx);
        AppState::set_global(app_state.clone(), cx);
        let settings = r#"{"language_models":{"openai_compatible":{
                "settings-retry":{"api_url":"https://settings-provider.example/v1",
                "available_models":[]}
            }}}"#;
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store
                .set_user_settings(settings, cx)
                .expect("provider settings");
        });
        let provider = Arc::new(OpenAiCompatibleLanguageModelProvider::new(
            Arc::from("settings-retry"),
            app_state.client.http_client(),
            credentials.clone(),
            cx,
        ));
        let env_var = EnvVar {
            name: SharedString::from("TEST_SETTINGS_API_KEY"),
            value: None,
        };
        let state = provider.observable_entity().expect("provider state");
        state.update(cx, |state, _| {
            state.api_key_state = ApiKeyState::new(SharedString::from(url), env_var);
        });
        LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
            registry.register_provider(provider.clone(), cx);
            registry.authenticate_providers(cx);
        });
        provider
    });
    let (settings_window, cx) =
        cx.add_window_view(|window, cx| SettingsWindow::new(None, window, cx));
    cx.run_until_parked();
    for release in [None, Some(release)] {
        if let Some(release) = release {
            release.send(()).expect("authentication remains live");
            cx.run_until_parked();
        }
        cx.cx.update(|cx| {
            LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
                registry.register_provider(provider.clone(), cx);
                registry.authenticate_providers(cx);
                registry.authenticate_providers(cx);
            });
        });
        cx.run_until_parked();
        credentials.assert_reads(&[url]);
    }
    cx.cx
        .update(|cx| open_settings_editor(Some("llm_providers"), None, None, cx));
    cx.run_until_parked();
    credentials.assert_reads(&[url; 2]);
    settings_window.update(cx, |_, cx| cx.notify());
    cx.draw(
        point(px(0.), px(0.)),
        gpui::size(px(1000.), px(700.)),
        |_, _| settings_window.clone().into_any_element(),
    );
    cx.run_until_parked();
    credentials.assert_reads(&[url; 2]);
}
