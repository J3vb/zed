use super::tests::{
    FakeServer, MODEL, open_page, stored_key, use_settings_file, user_server_settings,
};
use super::*;
use gpui::TestAppContext;
use parking_lot::Mutex;
use std::sync::Arc;

#[gpui::test]
async fn personal_server_refuses_an_external_model_without_changing_it(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        models: vec![(MODEL.into(), "loaded")],
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    let result = cx
        .update(|_, cx| LocalAgentsPage::preflight_personal_server(cx))
        .await;
    assert!(
        result
            .expect_err("external server")
            .to_string()
            .contains("another program")
    );
    assert!(
        cx.update(|_, cx| LocalAgentsPage::set_personal_server_running(true, cx))
            .is_err()
    );
    page.read_with(cx, |page, cx| {
        let store = page.store.read(cx);
        assert!(!store.connection_locked());
        assert!(!store.owns_engine());
        assert_eq!(store.state_of(MODEL), Some(ModelState::Loaded));
    });
    assert!(server.lock().requests.is_empty());
}

#[gpui::test]
async fn personal_server_replaces_the_key_only_after_confirmation(cx: &mut TestAppContext) {
    let server = Arc::new(Mutex::new(FakeServer {
        offline: true,
        ..Default::default()
    }));
    let (page, cx) = open_page(&server, None, cx);
    use_settings_file(cx).await;
    let _provider = cx.update(|_, cx| {
        release_channel::init_test(
            "0.0.0".parse().expect("version"),
            release_channel::ReleaseChannel::Stable,
            cx,
        );
        LlamaCppLanguageModelProvider::new(
            cx.http_client(),
            zed_credentials_provider::global(cx),
            cx,
        )
    });
    let settings = page.read_with(cx, |page, _| page.server_settings.clone());
    page.update(cx, |page, cx| {
        page.store
            .update(cx, |store, _| store.simulate_stopped_model())
    });
    settings.update(cx, |settings, cx| settings.set_allow_network(true, cx));
    assert!(user_server_settings(cx).allow_network);
    let address = "http://localhost:8080";
    let original = stored_key(address, cx).await.expect("original key");

    for answer in ["Cancel", "Turn Off and Replace Key"] {
        settings.update_in(cx, |settings, window, cx| {
            settings.confirm_private_access(window, cx)
        });
        cx.run_until_parked();
        assert!(cx.has_pending_prompt());
        cx.simulate_prompt_answer(answer);
        cx.run_until_parked();
        let key = stored_key(address, cx).await.expect("stored key");
        assert_eq!(key == original, answer == "Cancel");
        assert_eq!(user_server_settings(cx).allow_network, answer == "Cancel");
    }
    page.read_with(cx, |page, cx| {
        let store = page.store.read(cx);
        assert!(!store.owns_engine());
        assert!(!store.connection_locked());
        assert!(store.key_replaced());
        assert!(store.error().is_none());
    });
}
