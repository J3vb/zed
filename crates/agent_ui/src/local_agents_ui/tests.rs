mod catalog;
mod server_settings;
use super::*;
use credentials_provider::test_support::FakeCredentialsProvider;
use fs::Fs as _;
use gpui::{TestAppContext, VisualTestContext};
use http_client::{AsyncBody, FakeHttpClient, Method, Response};
use language_models::provider::llama_cpp::LlamaCppServerSettings;
use parking_lot::Mutex;
use serde_json::{Value, json};
pub(super) use server_settings::*;
use std::sync::Arc;

pub(super) const MODEL: &str = "acme/Tiny-1B-GGUF:Q4_K_M";

/// The models of a pretend llama.cpp router, with their status.
#[derive(Default)]
pub(super) struct FakeServer {
    pub(super) models: Vec<(String, &'static str)>,
    pub(super) requests: Vec<String>,
    pub(super) offline: bool,
    pub(super) refuse_actions: bool,
    pub(super) single_model: bool,
    pub(super) api_key: Option<&'static str>,
}

fn serve(server: &Mutex<FakeServer>, method: Method, uri: &str, body: &str) -> (u16, String) {
    let json = |value: Value| (200, value.to_string());
    if uri.starts_with("https://huggingface.co/api/models?") {
        return json(json!([
            { "id": "acme/Tiny-1B-GGUF", "gguf": { "total": 1_000_000_000u64 } },
            { "id": "acme/Huge-900B-GGUF", "gguf": { "total": 900_000_000_000u64 } }
        ]));
    }
    if uri.starts_with("https://huggingface.co/api/models/acme/Tiny-1B-GGUF/tree/main") {
        return json(json!([
            { "type": "file", "path": "Tiny-1B-Q4_K_M.gguf", "size": 600_000_000 },
            { "type": "file", "path": "Tiny-1B-Q8_0.gguf", "size": 1_100_000_000 }
        ]));
    }
    let mut server = server.lock();
    if server.offline {
        return (503, "offline".into());
    }
    let path = uri.trim_start_matches("http://localhost:8080");
    if method == Method::GET {
        if path != "/v1/models" {
            return (404, String::new());
        }
        let models = server
            .models
            .iter()
            .map(|(id, status)| {
                if server.single_model {
                    json!({ "id": id })
                } else {
                    json!({ "id": id, "status": { "value": status }, "can_remove": true })
                }
            })
            .collect::<Vec<_>>();
        return json(json!({ "data": models }));
    }
    server.requests.push(format!("{method} {path} {body}"));
    if server.refuse_actions {
        return (
            400,
            json!({ "error": { "message": "no space left" } }).to_string(),
        );
    }
    match (method, path) {
        (Method::POST, "/models") => server.models.push((MODEL.into(), "downloading")),
        (Method::POST, "/models/load") => server.models[0].1 = "loaded",
        (Method::POST, "/models/unload") => server.models[0].1 = "unloaded",
        (Method::DELETE, _) => server.models.clear(),
        _ => return (404, String::new()),
    }
    json(json!({ "success": true }))
}

pub(super) fn open_page<'a>(
    server: &Arc<Mutex<FakeServer>>,
    hardware: Option<Hardware>,
    cx: &'a mut TestAppContext,
) -> (Entity<LocalAgentsPage>, &'a mut VisualTestContext) {
    crate::test_support::init_test(cx);
    cx.update(|cx| {
        cx.set_global(zed_credentials_provider::ZedCredentialsProvider(Arc::new(
            FakeCredentialsProvider::default(),
        )));
        LanguageModelRegistry::test(cx);
        let server = server.clone();
        cx.set_http_client(FakeHttpClient::create(move |mut request| {
            let server = server.clone();
            async move {
                let mut body = String::new();
                futures::AsyncReadExt::read_to_string(request.body_mut(), &mut body).await?;
                let uri = request.uri().to_string();
                let authorization = request
                    .headers()
                    .get("Authorization")
                    .map(|value| value.as_bytes().to_vec());
                let expected = server
                    .lock()
                    .api_key
                    .map(|key| format!("Bearer {key}").into_bytes());
                if uri.starts_with("http://localhost")
                    && expected.is_some()
                    && authorization != expected
                {
                    return Ok(Response::builder().status(401).body("denied".into())?);
                }
                let (status, body) = serve(&server, request.method().clone(), &uri, &body);
                Ok(Response::builder()
                    .status(status)
                    .body(AsyncBody::from(body))?)
            }
        }));
        LocalModelStore::global(cx).update(cx, |store, _| store.set_hardware(hardware));
    });
    let (page, cx) = cx.add_window_view(LocalAgentsPage::new);
    cx.simulate_accessibility_activation();
    cx.run_until_parked();
    (page, cx)
}

fn tree(cx: &mut VisualTestContext) -> String {
    cx.run_until_parked();
    cx.update(|window, _| {
        window.refresh();
    });
    cx.run_until_parked();
    cx.update(|window, _| window.debug_a11y_tree_json().expect("page"))
}

fn hardware(total_gigabytes: u64) -> Option<Hardware> {
    Some(Hardware {
        total_memory: total_gigabytes * 1024 * 1024 * 1024,
        used_memory: 0,
        gpu: None,
    })
}
