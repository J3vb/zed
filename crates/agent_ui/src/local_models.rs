mod engine;
mod hardware;
mod hub;
mod installation;
mod monitor;
pub(crate) use hardware::*;
pub(crate) use hub::*;

use std::{
    net::IpAddr,
    sync::Arc,
    time::{Duration, Instant},
};

use collections::HashMap;
use credentials_provider::CredentialsProvider;
use fs::Fs;
use futures::{FutureExt as _, future};
use gpui::{App, AppContext as _, Context, Entity, Global, SharedString, Subscription, Task};
use http_client::{CustomHeaders, HttpClient};
use language_model::{ApiKeyState, LanguageModel, LanguageModelRegistry};
use language_models::provider::llama_cpp::{
    API_KEY_ENV_VAR, LlamaCppLanguageModelProvider, PROVIDER_ID,
};
use llama_cpp::{DownloadProgress, ModelEntry};
use project::DisableAiSettings;
use settings::{LlamaCppSettingsContent, Settings as _, SettingsStore, update_settings_file};
use sysinfo::{MemoryRefreshKind, RefreshKind, System};
use url::{Host, Url};
use util::ResultExt as _;

use crate::{
    local_engine::{EngineConfig, ListenerCheck, ProgramSource, network_address},
    local_engine_install::{InstallProgress, install},
};

use personal_server::PRIVATE_MODEL_LOCK;

#[path = "local_personal_server.rs"]
mod personal_server;

const HUGGING_FACE_URL: &str = "https://huggingface.co";
const HUB_RESULT_LIMIT: &str = "40";
const WATCH_INTERVAL: Duration = Duration::from_secs(2);
const INSTALL_PROGRESS_INTERVAL: Duration = Duration::from_millis(300);
const GIB: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum EngineState {
    Connecting,
    Offline(SharedString),
    /// The server was started with one fixed model, so it can't switch models.
    SingleModel(Vec<ModelEntry>),
    Router(Vec<ModelEntry>),
}

impl EngineState {
    fn from_entries(entries: Vec<ModelEntry>) -> Self {
        // A single-model server always lists its model, so only a router can be empty.
        if entries.is_empty() || entries.iter().any(ModelEntry::is_router_entry) {
            Self::Router(entries)
        } else {
            Self::SingleModel(entries)
        }
    }

    pub fn entries(&self) -> &[ModelEntry] {
        match self {
            Self::Connecting | Self::Offline(_) => &[],
            Self::SingleModel(entries) | Self::Router(entries) => entries,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ModelState {
    Unloaded,
    Loading,
    Loaded,
    Downloading,
    Incomplete,
}

impl ModelState {
    pub fn of(entry: &ModelEntry) -> Self {
        match entry.status.as_ref().map(|status| status.value.as_str()) {
            None | Some("loaded" | "sleeping") => Self::Loaded,
            Some("loading") => Self::Loading,
            Some("downloading" | "downloaded") => Self::Downloading,
            Some("incomplete") => Self::Incomplete,
            Some(_) => Self::Unloaded,
        }
    }
}

struct Connection {
    http_client: Arc<dyn HttpClient>,
    api_url: SharedString,
    api_key: Option<Arc<str>>,
    headers: CustomHeaders,
}

/// Tracks the llama.cpp server and its models for the Local Agents page and the
/// agent panel's new thread menu.
pub(crate) struct LocalModelStore {
    credentials_provider: Arc<dyn CredentialsProvider>,
    api_key_state: ApiKeyState,
    api_url: SharedString,
    engine: EngineState,
    engine_process: Option<util::process::Child>,
    personal_server_running: bool,
    verified_process: Option<(u32, Instant)>,
    replacing_key: bool,
    key_replaced: bool,
    listener_check: ListenerCheck,
    /// Awaits previously killed `llama-server` processes so rapid restarts never leak or race on the port.
    stop_task: Option<futures::future::Shared<Task<()>>>,
    /// What the running `engine_process` was started with.
    running_config: Option<EngineConfig>,
    /// Starting or restarting, until the process exists.
    engine_task: Option<Task<()>>,
    program: Option<ProgramSource>,
    program_task: Option<Task<()>>,
    installing: Option<(Arc<InstallProgress>, Task<()>)>,
    start_when_offline: bool,
    /// Models to put back in memory once the server is up again.
    models_to_load: Vec<String>,
    network_address: Option<IpAddr>,
    downloads: HashMap<String, DownloadProgress>,
    pending_actions: HashMap<String, Task<()>>,
    error: Option<SharedString>,
    hardware: Option<Hardware>,
    hardware_task: Option<Task<()>>,
    refresh_task: Option<Task<()>>,
    refresh_again: bool,
    watch_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

/// Starts the llama.cpp server along with Zed when the user asked for that.
pub(crate) fn init(cx: &mut App) {
    // Deferred so that the language model providers exist.
    cx.defer(|cx| {
        if LlamaCppLanguageModelProvider::settings(cx)
            .server
            .start_with_zed
            && !DisableAiSettings::get_global(cx).disable_ai
        {
            LocalModelStore::global(cx).update(cx, |store, cx| store.start_engine_when_offline(cx));
        }
    });
}

/// The thinking level that the user picked for new threads with this model.
pub(crate) fn thinking_choice(model: &LanguageModel, cx: &App) -> Option<String> {
    LlamaCppLanguageModelProvider::settings(cx)
        .server
        .models
        .get(model.id.0.as_ref())?
        .thinking
        .clone()
}

struct GlobalLocalModelStore(Entity<LocalModelStore>);

impl Global for GlobalLocalModelStore {}

impl LocalModelStore {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(store) = cx.try_global::<GlobalLocalModelStore>() {
            return store.0.clone();
        }
        let store = cx.new(Self::new);
        cx.set_global(GlobalLocalModelStore(store.clone()));
        store
    }

    fn new(cx: &mut Context<Self>) -> Self {
        let api_url = LlamaCppLanguageModelProvider::api_url(cx);
        let subscriptions = vec![
            cx.observe_global::<SettingsStore>(|this, cx| {
                let has_path = LlamaCppLanguageModelProvider::settings(cx)
                    .server
                    .path
                    .is_some();
                if this
                    .program
                    .is_some_and(|program| (program == ProgramSource::Chosen) != has_path)
                {
                    this.detect_program(cx);
                }
                let api_url = LlamaCppLanguageModelProvider::api_url(cx);
                if this.block_unsafe_connection(&api_url, cx) {
                    return;
                }
                if this.api_url != api_url {
                    this.api_url = api_url.clone();
                    this.watch_task = None;
                    let credentials_provider = this.credentials_provider.clone();
                    this.api_key_state.handle_url_change(
                        api_url,
                        |this| &mut this.api_key_state,
                        credentials_provider,
                        cx,
                    );
                    let runs_engine = this.owns_engine();
                    if runs_engine && this.is_local() {
                        this.restart_engine(cx);
                    } else if runs_engine {
                        this.stop_engine(cx);
                    }
                    this.engine = EngineState::Connecting;
                    this.downloads.clear();
                    this.error = None;
                    this.refresh(cx);
                    cx.notify();
                }
            }),
            cx.subscribe(
                &LanguageModelRegistry::global(cx),
                |this, _, event, cx| match event {
                    // While something loads the watcher already polls, and the
                    // provider reports every progress tick.
                    language_model::Event::ProviderStateChanged(provider)
                        if *provider == PROVIDER_ID && this.watch_task.is_none() =>
                    {
                        // The user may just have entered the API key in the settings.
                        if matches!(this.engine, EngineState::Offline(_)) {
                            this.retry(cx)
                        } else {
                            this.refresh(cx)
                        }
                    }
                    _ => {}
                },
            ),
            cx.on_app_quit(|this, _| {
                if let Some(mut process) = this.engine_process.take() {
                    process.kill().log_err();
                }
                future::ready(())
            }),
        ];
        let mut this = Self {
            credentials_provider: zed_credentials_provider::global(cx),
            api_key_state: ApiKeyState::new(api_url.clone(), API_KEY_ENV_VAR.clone()),
            api_url,
            engine: EngineState::Connecting,
            engine_process: None,
            personal_server_running: false,
            verified_process: None,
            replacing_key: false,
            key_replaced: false,
            listener_check: ListenerCheck::System,
            stop_task: None,
            running_config: None,
            engine_task: None,
            program: None,
            program_task: None,
            installing: None,
            start_when_offline: false,
            models_to_load: Vec::new(),
            network_address: None,
            downloads: HashMap::default(),
            pending_actions: HashMap::default(),
            error: None,
            hardware: None,
            hardware_task: None,
            refresh_task: None,
            refresh_again: false,
            watch_task: None,
            _subscriptions: subscriptions,
        };
        this.refresh(cx);
        this
    }
}

pub(crate) fn update_llama_cpp_settings(
    cx: &App,
    update: impl FnOnce(&mut LlamaCppSettingsContent) + Send + 'static,
) {
    update_settings_file(<dyn Fs>::global(cx), cx, move |settings, _| {
        update(
            settings
                .language_models
                .get_or_insert_default()
                .llama_cpp
                .get_or_insert_default(),
        )
    });
}

fn is_local_url(url: &str) -> bool {
    match Url::parse(url).ok().as_ref().and_then(Url::host) {
        Some(Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        None => false,
    }
}

#[cfg(test)]
mod tests;
