use super::*;
use http_client::CustomHeaders;
use language_model::LanguageModelRegistry;
use std::sync::Arc;

#[test]
fn personal_server_accepts_only_the_managed_http_origin() {
    for address in ["http://localhost:8080", "http://127.0.0.1:8080/"] {
        assert_eq!(managed_port(address), Some(8080));
    }
    for address in [
        "https://localhost:8080",
        "http://localhost:0",
        "http://127.0.0.2:8080",
        "http://[::1]:8080",
        "http://localhost:8080/other",
        "http://0.0.0.0:8080",
        "http://192.0.2.1:8080",
        "http://other@localhost:8080",
        "http://localhost:8080?test",
    ] {
        assert!(managed_port(address).is_none());
    }
}

#[test]
fn personal_server_probe_requires_a_fresh_local_model() {
    for (status, body, expected) in [
        (200u16, r#"{"data":[{"id":"local"}]}"#, true),
        (302, r#"{"data":[{"id":"local"}]}"#, false),
        (200, r#"{"data":[]}"#, false),
        (
            200,
            r#"{"data":[{"id":"local","status":{"value":"incomplete"}}]}"#,
            false,
        ),
        (401, "private details", false),
    ] {
        let connection = Connection {
            http_client: http_client::FakeHttpClient::create(move |request| async move {
                assert_eq!(request.uri().to_string(), "http://127.0.0.1:8080/v1/models");
                Ok(http_client::Response::builder()
                    .status(status)
                    .body(AsyncBody::from(body))?)
            }),
            api_url: "http://localhost:8080".into(),
            api_key: None,
            headers: CustomHeaders::default(),
        };
        let result = futures::executor::block_on(probe_models(&connection, 8080));
        assert_eq!(result.is_ok(), expected);
        if let Err(error) = result {
            assert!(!error.to_string().contains("private details"));
        }
    }
}

#[gpui::test]
async fn personal_server_blocks_direct_access_and_remote_addresses(cx: &mut gpui::TestAppContext) {
    use crate::local_server_ui::LocalServerSettings;
    use credentials_provider::test_support::FakeCredentialsProvider;
    use gpui::BorrowAppContext as _;
    crate::test_support::init_test(cx);
    let store = cx.update(|cx| {
        cx.set_global(zed_credentials_provider::ZedCredentialsProvider(Arc::new(
            FakeCredentialsProvider::default(),
        )));
        LanguageModelRegistry::test(cx);
        cx.set_http_client(http_client::FakeHttpClient::with_404_response());
        let store = LocalModelStore::global(cx);
        store.update(cx, |store, _| store.personal_server_running = true);
        store
    });
    let (settings, cx) = cx.add_window_view(LocalServerSettings::new);
    settings.update(cx, |settings, cx| settings.set_allow_network(true, cx));
    assert!(
        store
            .update(cx, |store, cx| store.connect_to(
                "http://192.0.2.1:8080".into(),
                None,
                cx
            ))
            .await
            .is_err()
    );
    cx.run_until_parked();
    cx.update(|_, cx| {
        cx.update_global(|settings: &mut SettingsStore, cx| {
            settings.set_user_settings(
                r#"{"language_models":{"llama_cpp":{"api_url":"http://192.0.2.1:8080","server":{"allow_network":true}}}}"#,
                cx,
            ).result().expect("fake settings");
        });
    });
    cx.run_until_parked();
    store.read_with(cx, |store, cx| {
        assert_eq!(
            LlamaCppLanguageModelProvider::api_url(cx),
            "http://localhost:8080"
        );
        assert_eq!(store.api_url(), "http://localhost:8080");
        assert!(!store.direct_access(cx));
        assert!(store.api_key().is_none());
    });
}
