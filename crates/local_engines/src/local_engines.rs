//! Runs Basalt and Ollama next to llama.cpp, and measures which one is fastest.

pub mod download;
pub mod gateway;
pub mod install;
pub mod model_files;
pub mod packs;
pub mod runner;
pub mod speed_test;

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use anyhow::{Result, bail};
use futures::{AsyncReadExt as _, future::BoxFuture};
use http_client::{AsyncBody, HttpClient, Method, Request};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use util::ResultExt as _;

/// An engine that runs local models instead of llama.cpp.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OtherEngine {
    Basalt,
    Ollama,
}

impl OtherEngine {
    pub const ALL: [Self; 2] = [Self::Basalt, Self::Ollama];

    pub fn name(self) -> &'static str {
        match self {
            Self::Basalt => "Basalt",
            Self::Ollama => "Ollama",
        }
    }

    /// How the settings file calls this engine.
    pub fn id(self) -> &'static str {
        match self {
            Self::Basalt => "basalt",
            Self::Ollama => "ollama",
        }
    }

    pub fn from_id(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|engine| engine.id() == id)
    }
}

const MAX_ANSWER_BYTES: u64 = 16 * 1024 * 1024;

/// Where a model answers, in the OpenAI format.
#[derive(Clone)]
pub struct Endpoint {
    pub api_url: String,
    pub api_key: Option<Arc<str>>,
    /// What this server calls the model.
    pub model: String,
}

/// An engine with its model in memory. Dropping it stops the engine.
pub struct RunningEngine {
    pub endpoint: Endpoint,
    /// What the model can do, in the format of llama.cpp's `/props`.
    pub props: Value,
    pub process: Option<EngineProcess>,
}

/// Starts an engine with a model that llama.cpp knows by this name, from this file.
pub trait StartEngine: Send + Sync {
    fn start(
        &self,
        engine: OtherEngine,
        model: &str,
        model_file: Option<PathBuf>,
    ) -> BoxFuture<'static, Result<RunningEngine>>;
}

/// A server and everything it started, which ends together with this value.
pub struct EngineProcess {
    child: util::process::Child,
}

impl EngineProcess {
    pub fn new(child: util::process::Child) -> Self {
        Self { child }
    }

    /// How the process ended, if it did.
    pub fn stopped(&mut self) -> Option<String> {
        match self.child.try_status() {
            Ok(None) => None,
            Ok(Some(status)) => Some(status.to_string()),
            Err(error) => Some(error.to_string()),
        }
    }

    /// Stops the process and waits until its memory is free again.
    pub async fn stop(mut self) {
        self.child.kill().log_err();
        self.child.status().await.log_err();
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_status(), Ok(None)) {
            self.child.kill().log_err();
        }
    }
}

/// What an engine says about a request that it refused.
pub(crate) fn error_message(answer: &str) -> Option<String> {
    let answer = serde_json::from_str::<Value>(answer).ok()?;
    let error = answer.get("error")?;
    Some(error.get("message").unwrap_or(error).as_str()?.to_string())
}

/// Sends a short question to an engine: with a body as POST, and without one as GET.
pub async fn ask(
    http_client: &dyn HttpClient,
    endpoint: &Endpoint,
    path: &str,
    body: Option<Value>,
) -> Result<Value> {
    let mut request = Request::builder()
        .method(if body.is_some() {
            Method::POST
        } else {
            Method::GET
        })
        .uri(format!("{}{path}", endpoint.api_url))
        .header("Content-Type", "application/json");
    if let Some(api_key) = &endpoint.api_key {
        request = request.header("Authorization", format!("Bearer {api_key}"));
    }
    let body = body.map_or_else(AsyncBody::empty, |body| AsyncBody::from(body.to_string()));
    let mut response = http_client.send(request.body(body)?).await?;
    let mut text = String::new();
    response
        .body_mut()
        .take(MAX_ANSWER_BYTES)
        .read_to_string(&mut text)
        .await?;
    if !response.status().is_success() {
        bail!(error_message(&text).unwrap_or_else(|| response.status().to_string()));
    }
    Ok(serde_json::from_str(&text)?)
}

pub async fn wait(duration: Duration) {
    #[allow(
        clippy::disallowed_methods,
        reason = "this crate doesn't use GPUI, also not in its tests"
    )]
    smol::Timer::after(duration).await;
}

const SECRET_WORDS: [&str; 5] = ["API_KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL"];

/// Keeps keys of other services, and the user's own settings for these programs,
/// away from an engine.
pub(crate) fn clean_environment(command: &mut Command) {
    for (name, _) in std::env::vars_os() {
        let upper = name.to_string_lossy().to_ascii_uppercase();
        let is_private = SECRET_WORDS.iter().any(|word| upper.contains(word))
            || ["OLLAMA_", "BASALT_", "UV_", "PYTHON"]
                .iter()
                .any(|prefix| upper.starts_with(prefix));
        if is_private {
            command.env_remove(name);
        }
    }
}

/// Lets only this user read a folder, where the system does not do that by itself.
#[cfg_attr(not(unix), allow(unused_variables))]
pub(crate) fn make_private(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).log_err();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn engine_ids_can_be_read_back() {
        for engine in OtherEngine::ALL {
            assert_eq!(OtherEngine::from_id(engine.id()), Some(engine));
        }
        assert_eq!(OtherEngine::from_id("vllm"), None);
    }
}
