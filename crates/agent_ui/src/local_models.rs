use std::{net::IpAddr, path::PathBuf, sync::Arc, time::Duration};

use anyhow::{Context as _, Result};
use collections::HashMap;
use credentials_provider::CredentialsProvider;
use fs::Fs;
use futures::{AsyncReadExt as _, FutureExt as _, StreamExt as _, future};
use gpui::{
    App, AppContext as _, Context, Entity, Global, SharedString, Subscription, Task, TaskExt as _,
};
use http_client::{AsyncBody, CustomHeaders, HttpClient};
use language_model::{ApiKeyState, LanguageModel, LanguageModelRegistry};
use language_models::provider::llama_cpp::{
    API_KEY_ENV_VAR, LlamaCppLanguageModelProvider, PROVIDER_ID,
};
use llama_cpp::{
    DownloadProgress, ModelAction, ModelEntry, ModelEvent, get_models, run_model_action,
    stream_model_events,
};
use local_engines::{
    Endpoint, OtherEngine, ask,
    gateway::Gateway,
    model_files::{download_folder, model_file},
    runner::{forget_ollama_models, forget_removed_ollama_models},
};
use project::DisableAiSettings;
use serde::Deserialize;
use settings::{LlamaCppSettingsContent, Settings as _, SettingsStore, update_settings_file};
use sysinfo::{MemoryRefreshKind, RefreshKind, System};
use url::{Host, Url};
use util::{ResultExt as _, command::new_command};

use crate::{
    local_engine::{
        EngineConfig, ProgramSource, generate_api_key, last_log_line, log_path, network_address,
        nvidia_smi_program,
    },
    local_engine_install::{InstallProgress, install},
};

const HUGGING_FACE_URL: &str = "https://huggingface.co";
const HUB_RESULT_LIMIT: &str = "40";
const MAX_HUB_JSON_BYTES: u64 = 16 * 1024 * 1024;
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

/// What has to come back after a speed test.
struct Pause {
    was_running: bool,
    models: Vec<String>,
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
    /// Where llama.cpp on this PC puts what it downloads.
    download_folder: Option<PathBuf>,
    credentials_provider: Arc<dyn CredentialsProvider>,
    api_key_state: ApiKeyState,
    api_url: SharedString,
    engine: EngineState,
    engine_process: Option<util::process::Child>,
    /// Awaits previously killed `llama-server` processes so rapid restarts never leak or race on the port.
    stop_task: Option<futures::future::Shared<Task<()>>>,
    /// What the running `engine_process` was started with.
    running_config: Option<EngineConfig>,
    /// Passes requests on to the engine of their model, when llama.cpp is not the only one.
    gateway: Option<(Arc<Gateway>, Task<()>)>,
    /// A speed test needs all memory, so nothing may start until it is done.
    pause: Option<Pause>,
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
                let gateway = this.gateway.take().map(|(gateway, _)| gateway);
                async move {
                    if let Some(gateway) = gateway {
                        gateway.stop().await;
                    }
                }
            }),
        ];
        let mut this = Self {
            download_folder: download_folder(),
            credentials_provider: zed_credentials_provider::global(cx),
            api_key_state: ApiKeyState::new(api_url.clone(), API_KEY_ENV_VAR.clone()),
            api_url,
            engine: EngineState::Connecting,
            engine_process: None,
            stop_task: None,
            running_config: None,
            gateway: None,
            pause: None,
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

    pub fn engine(&self) -> &EngineState {
        &self.engine
    }

    /// Where the server's program comes from, once known.
    pub fn program(&self) -> Option<ProgramSource> {
        self.program
    }

    #[cfg(test)]
    pub fn set_program(&mut self, program: ProgramSource) {
        self.program = Some(program);
    }

    pub fn detect_program(&mut self, cx: &mut Context<Self>) {
        let settings = LlamaCppLanguageModelProvider::settings(cx).server.clone();
        let fs = <dyn Fs>::global(cx);
        self.program_task = Some(cx.spawn(async move |this, cx| {
            let program = cx
                .background_spawn(
                    async move { ProgramSource::detect(&settings, fs.as_ref()).await },
                )
                .await;
            this.update(cx, |this, cx| {
                this.program = Some(program);
                cx.notify();
            })
            .ok();
        }));
    }

    pub fn install_progress(&self) -> Option<&InstallProgress> {
        self.installing.as_ref().map(|(progress, _)| &**progress)
    }

    #[cfg(test)]
    pub fn set_installing(&mut self, progress: Arc<InstallProgress>, cx: &mut Context<Self>) {
        self.installing = Some((
            progress,
            cx.spawn(async move |_, _| futures::future::pending().await),
        ));
        cx.notify();
    }

    /// Downloads llama.cpp and starts it.
    pub fn install_engine(&mut self, cx: &mut Context<Self>) {
        if self.installing.is_some() || self.owns_engine() {
            return;
        }
        self.error = None;
        let progress = Arc::new(InstallProgress::default());
        let installed = cx.background_spawn(install(
            cx.http_client(),
            <dyn Fs>::global(cx),
            cx.background_executor().clone(),
            progress.clone(),
        ));
        let task = cx.spawn(async move |this, cx| {
            let mut installed = installed.fuse();
            let result = loop {
                let timer = cx.background_executor().timer(INSTALL_PROGRESS_INTERVAL);
                futures::select_biased! {
                    result = installed => break result,
                    _ = timer.fuse() => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            this.update(cx, |this, cx| {
                match result {
                    Ok(()) => {
                        this.program = Some(ProgramSource::InstalledByZed);
                        this.start_engine(cx);
                    }
                    Err(error) => this.set_error(format!("{error:#}"), cx),
                }
                this.installing = None;
                cx.notify();
            })
            .ok();
        });
        self.installing = Some((progress, task));
        cx.notify();
    }

    pub fn cancel_install(&mut self, cx: &mut Context<Self>) {
        self.installing = None;
        cx.notify();
    }

    pub fn is_starting_engine(&self) -> bool {
        self.engine_task.is_some()
            || self.engine_process.is_some()
                && matches!(
                    self.engine,
                    EngineState::Offline(_) | EngineState::Connecting
                )
    }

    /// Whether Zed runs the server, instead of another program or computer.
    pub fn owns_engine(&self) -> bool {
        self.engine_process.is_some() || self.engine_task.is_some()
    }

    /// Whether the running server doesn't use the current settings yet.
    pub fn needs_restart(&self, cx: &App) -> bool {
        self.running_config.is_some() && self.running_config != self.engine_config(cx).ok()
    }

    pub fn needs_restart_for(&self, model: &str, cx: &App) -> bool {
        self.running_config.as_ref().is_some_and(|config| {
            let wanted = LlamaCppLanguageModelProvider::settings(cx)
                .server
                .models
                .get(model)
                .and_then(|options| options.context_size);
            config.context_size(model) != wanted
                || config.engines().get(model) != self.chosen_engine(model, cx).as_ref()
        })
    }

    /// The engine that the user picked for this model, unless that is llama.cpp.
    pub fn chosen_engine(&self, model: &str, cx: &App) -> Option<OtherEngine> {
        let options = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .models
            .get(model)?;
        OtherEngine::from_id(options.engine.as_deref()?)
    }

    /// Whether the running server uses this engine for one of its models.
    pub fn uses_engine(&self, engine: OtherEngine) -> bool {
        self.running_config
            .as_ref()
            .is_some_and(|config| config.engines().values().any(|used| *used == engine))
    }

    pub fn file_of(&self, model: &str) -> Option<PathBuf> {
        self.engine
            .entries()
            .iter()
            .find(|entry| entry.id == model)
            .and_then(model_file)
    }

    /// Selects the file of a model in the file manager.
    pub fn show_model_file(&mut self, model: &str, cx: &mut Context<Self>) {
        let Some(entry) = self.engine.entries().iter().find(|entry| entry.id == model) else {
            return;
        };
        let entry = entry.clone();
        cx.spawn(async move |this, cx| {
            let file = cx
                .background_spawn(async move { model_file(&entry).filter(|file| file.exists()) })
                .await;
            this.update(cx, |this, cx| match file {
                // llama.cpp can mix slashes, which Explorer doesn't accept.
                Some(file) => cx.reveal_path(&file.components().collect::<PathBuf>()),
                None => this.set_error("Couldn't find the file of this model on this PC.", cx),
            })
        })
        .detach_and_log_err(cx);
    }

    /// Opens the folder with downloaded models, or the user's own model folder
    /// when nothing was downloaded yet.
    pub fn open_model_folder(&mut self, cx: &mut Context<Self>) {
        let own_folder = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .models_dir
            .as_ref()
            .map(PathBuf::from);
        let download_folder = self.download_folder.clone();
        cx.spawn(async move |this, cx| {
            let folder = cx
                .background_spawn(async move {
                    [download_folder, own_folder]
                        .into_iter()
                        .flatten()
                        .find(|folder| folder.is_dir())
                })
                .await;
            this.update(cx, |this, cx| match folder {
                Some(folder) => cx.open_with_system(&folder),
                None => this.set_error("No model has been downloaded to this PC yet.", cx),
            })
        })
        .detach_and_log_err(cx);
    }

    pub fn is_testing(&self) -> bool {
        self.pause.is_some()
    }

    /// How many answers the models are writing now, also for other computers.
    pub fn answers_in_progress(&self, cx: &App) -> Task<Result<usize>> {
        let connection = self.connection(cx);
        let endpoint = Endpoint {
            api_url: connection.api_url.trim_end_matches('/').to_string(),
            api_key: connection.api_key.clone(),
            model: String::new(),
        };
        let other = self
            .gateway
            .as_ref()
            .map_or(0, |(gateway, _)| gateway.answers_in_progress());
        let in_memory = self
            .engine
            .entries()
            .iter()
            .filter(|entry| {
                let runs_elsewhere = self
                    .running_config
                    .as_ref()
                    .is_some_and(|config| config.engines().contains_key(&entry.id));
                !runs_elsewhere
                    && entry
                        .status
                        .as_ref()
                        .is_some_and(|status| status.value == "loaded")
            })
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
        cx.background_spawn(async move {
            let mut answers = other;
            for model in in_memory {
                let query = url::form_urlencoded::Serializer::new(String::new())
                    .append_pair("model", &model)
                    .finish();
                let slots = ask(
                    connection.http_client.as_ref(),
                    &endpoint,
                    &format!("/slots?{query}"),
                    None,
                )
                .await?;
                answers += slots
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|slot| slot.get("is_processing") == Some(&true.into()))
                    .count();
            }
            Ok(answers)
        })
    }

    /// Stops the server and keeps it stopped until `resume_after_test`. The task ends
    /// when its memory is free.
    pub fn pause_for_test(&mut self, cx: &mut Context<Self>) -> Result<Task<()>> {
        anyhow::ensure!(
            self.is_local(),
            "The models run on another PC. Start the test there."
        );
        anyhow::ensure!(
            self.engine_task.is_none(),
            "Wait until the server has started."
        );
        let was_running = self.engine_process.is_some();
        anyhow::ensure!(
            was_running
                || self.engine.entries().is_empty()
                    && !matches!(self.engine, EngineState::Router(_)),
            "Another program runs llama.cpp now. Stop it first, because a test needs all memory."
        );
        self.pause = Some(Pause {
            was_running,
            models: self.loaded_models(),
        });
        self.start_when_offline = false;
        self.models_to_load.clear();
        let stopped = self.stop_running_process(cx);
        cx.notify();
        Ok(cx.background_spawn(async move {
            if let Some(stopped) = stopped {
                stopped.await;
            }
        }))
    }

    pub fn resume_after_test(&mut self, cx: &mut Context<Self>) {
        let Some(pause) = self.pause.take() else {
            return;
        };
        if pause.was_running {
            self.models_to_load = pause.models;
            self.launch_engine(cx);
        }
        cx.notify();
    }

    /// Stops the server when it uses this engine.
    pub fn stop_for(
        &mut self,
        engine: OtherEngine,
        cx: &mut Context<Self>,
    ) -> Option<futures::future::Shared<Task<()>>> {
        if !self.uses_engine(engine) {
            return None;
        }
        self.models_to_load = self.loaded_models();
        self.stop_running_process(cx)
    }

    fn loaded_models(&self) -> Vec<String> {
        self.engine
            .entries()
            .iter()
            .filter(|entry| ModelState::of(entry) == ModelState::Loaded)
            .map(|entry| entry.id.clone())
            .collect()
    }

    pub fn api_url(&self) -> &SharedString {
        &self.api_url
    }

    pub fn api_key(&self) -> Option<Arc<str>> {
        self.api_key_state.key(&self.api_url)
    }

    /// The environment variable that holds the API key, which the settings can't change.
    pub fn api_key_variable(&self) -> Option<&SharedString> {
        self.api_key_state
            .is_from_env_var()
            .then(|| self.api_key_state.env_var_name())
    }

    pub fn network_address(&self) -> Option<IpAddr> {
        self.network_address
    }

    pub fn set_error(&mut self, error: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.error = Some(error.into());
        cx.notify();
    }

    pub fn error(&self) -> Option<&SharedString> {
        self.error.as_ref()
    }

    pub fn dismiss_error(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        cx.notify();
    }

    pub fn is_pending(&self, model: &str) -> bool {
        self.pending_actions.contains_key(model)
    }

    pub fn download_progress(&self, model: &str) -> Option<DownloadProgress> {
        self.downloads.get(model).copied()
    }

    pub fn state_of(&self, model: &str) -> Option<ModelState> {
        self.engine
            .entries()
            .iter()
            .find(|entry| entry.id == model)
            .map(ModelState::of)
    }

    /// Memory of this computer, unless the server runs on another one.
    pub fn hardware(&self) -> Option<&Hardware> {
        self.hardware.as_ref().filter(|_| self.is_local())
    }

    #[cfg(test)]
    pub fn set_download_folder(&mut self, folder: Option<PathBuf>) {
        self.download_folder = folder;
    }

    #[cfg(test)]
    pub fn set_hardware(&mut self, hardware: Option<Hardware>) {
        self.hardware = hardware;
    }

    pub fn is_local(&self) -> bool {
        is_local_url(&self.api_url)
    }

    /// The address of the other computer that the server runs on.
    pub fn other_computer(&self) -> Option<String> {
        if self.is_local() {
            return None;
        }
        Some(Url::parse(&self.api_url).ok()?.host_str()?.to_string())
    }

    pub fn detect_hardware(&mut self, cx: &mut Context<Self>) {
        let has_gpu = self
            .hardware
            .as_ref()
            .is_none_or(|hardware| hardware.gpu.is_some());
        self.hardware_task = Some(cx.spawn(async move |this, cx| {
            let (hardware, network_address) = cx
                .background_spawn(async move {
                    let gpu = if has_gpu {
                        detect_nvidia_gpu().await
                    } else {
                        None
                    };
                    let network_address = network_address();
                    let system = System::new_with_specifics(
                        RefreshKind::nothing().with_memory(MemoryRefreshKind::nothing().with_ram()),
                    );
                    let hardware = Hardware {
                        total_memory: system.total_memory(),
                        used_memory: system.used_memory(),
                        gpu,
                    };
                    (hardware, network_address)
                })
                .await;
            this.update(cx, |this, cx| {
                this.hardware = Some(hardware);
                this.network_address = network_address;
                cx.notify();
            })
            .ok();
        }));
    }

    /// Refreshes after the user asked for it, looking up the API key again.
    pub fn retry(&mut self, cx: &mut Context<Self>) {
        if self.program == Some(ProgramSource::Missing) {
            self.detect_program(cx);
        }
        self.api_key_state = ApiKeyState::new(self.api_url.clone(), API_KEY_ENV_VAR.clone());
        // Completion is awaited through `refresh`, which joins this load.
        let _load = self.api_key_state.load_if_needed(
            self.api_url.clone(),
            |this: &mut Self| &mut this.api_key_state,
            self.credentials_provider.clone(),
            cx,
        );
        self.refresh(cx);
    }

    pub fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.refresh_task.is_some() {
            self.refresh_again = true;
            return;
        }
        let load_key = self.api_key_state.load_cached(
            self.api_url.clone(),
            |this: &mut Self| &mut this.api_key_state,
            self.credentials_provider.clone(),
            cx,
        );
        self.refresh_task = Some(cx.spawn(async move |this, cx| {
            load_key.await.log_err();
            let Ok(connection) = this.update(cx, |this, cx| this.connection(cx)) else {
                return;
            };
            let entries = get_models(
                connection.http_client.as_ref(),
                &connection.api_url,
                connection.api_key.as_deref(),
                &connection.headers,
            )
            .await;
            this.update(cx, |this, cx| {
                this.refresh_task = None;
                if this.api_url == connection.api_url {
                    this.apply_entries(entries, cx);
                }
                if std::mem::take(&mut this.refresh_again) {
                    this.refresh(cx);
                }
            })
            .ok();
        }));
    }

    fn connection(&self, cx: &App) -> Connection {
        Connection {
            http_client: cx.http_client(),
            api_url: self.api_url.clone(),
            api_key: self.api_key_state.key(&self.api_url),
            headers: LlamaCppLanguageModelProvider::settings(cx)
                .custom_headers
                .clone(),
        }
    }

    fn apply_entries(&mut self, entries: Result<Vec<ModelEntry>>, cx: &mut Context<Self>) {
        self.check_engine_process(cx);
        let engine = match entries {
            Ok(entries) => EngineState::from_entries(entries),
            Err(error) => EngineState::Offline(format!("{error:#}").into()),
        };
        if self.engine != engine {
            self.engine = engine;
            if !matches!(self.engine, EngineState::Offline(_)) {
                let provider = LanguageModelRegistry::read_global(cx).provider(&PROVIDER_ID);
                // Deferred because the provider's notification reaches this store.
                cx.defer(move |cx| {
                    if let Some(provider) = provider {
                        provider.refresh_models(cx);
                    }
                });
            }
            if self.hardware.is_some() {
                self.detect_hardware(cx);
            }
        }
        match &self.engine {
            EngineState::Offline(_) if std::mem::take(&mut self.start_when_offline) => {
                self.start_engine(cx)
            }
            EngineState::Offline(_) | EngineState::Connecting => {}
            EngineState::SingleModel(_) | EngineState::Router(_) => {
                self.start_when_offline = false;
                for model in std::mem::take(&mut self.models_to_load) {
                    if self.state_of(&model) == Some(ModelState::Unloaded) {
                        self.run(ModelAction::Load, model, cx);
                    }
                }
            }
        }
        let engine = &self.engine;
        self.downloads.retain(|model, _| {
            engine
                .entries()
                .iter()
                .any(|entry| entry.id == *model && ModelState::of(entry) == ModelState::Downloading)
        });
        if self.needs_watching() && self.watch_task.is_none() {
            self.watch(cx);
        }
        cx.notify();
    }

    fn check_engine_process(&mut self, cx: &mut Context<Self>) {
        let Some(process) = &mut self.engine_process else {
            return;
        };
        let status = match process.try_status() {
            Ok(None) => return,
            Ok(Some(status)) => status.to_string(),
            Err(error) => error.to_string(),
        };
        self.engine_process = None;
        self.running_config = None;
        self.stop_gateway(cx);
        self.models_to_load.clear();
        self.set_error(format!("llama-server stopped ({status})."), cx);
        cx.spawn(async move |this, cx| {
            let log = cx
                .background_spawn(async move { crate::local_engine::read_log_tail(&log_path()) })
                .await;
            let Some(log) = log else {
                return;
            };
            if let Some(line) = last_log_line(&log) {
                let error = format!("llama-server stopped ({status}): {line}");
                this.update(cx, |this, cx| {
                    // Unless the user already tried again.
                    if this.error.is_some() {
                        this.set_error(error, cx)
                    }
                })
                .ok();
            }
        })
        .detach();
    }

    fn needs_watching(&self) -> bool {
        self.is_starting_engine()
            // Only the last answer tells that another engine has loaded its model.
            || self.gateway.is_some() && !self.pending_actions.is_empty()
            || self.engine.entries().iter().any(|entry| {
                matches!(
                    ModelState::of(entry),
                    ModelState::Loading | ModelState::Downloading
                )
            })
    }

    /// Follows the server while a model downloads or loads, or the server starts.
    /// The event stream carries the download progress; polling covers servers
    /// without that stream.
    fn watch(&mut self, cx: &mut Context<Self>) {
        self.watch_task = Some(cx.spawn(async move |this, cx| {
            let mut events = None;
            let mut timer = cx.background_executor().timer(WATCH_INTERVAL).fuse();
            loop {
                if events.is_none() {
                    let Ok(connection) = this.update(cx, |this, cx| {
                        (!this.is_starting_engine()).then(|| this.connection(cx))
                    }) else {
                        return;
                    };
                    if let Some(connection) = connection {
                        events = stream_model_events(
                            connection.http_client.as_ref(),
                            &connection.api_url,
                            connection.api_key.as_deref(),
                            &connection.headers,
                        )
                        .await
                        .log_err();
                    }
                }
                let event = {
                    let mut next_event = std::pin::pin!(
                        async {
                            match &mut events {
                                Some(events) => events.next().await,
                                None => future::pending().await,
                            }
                        }
                        .fuse()
                    );
                    futures::select_biased! {
                        event = next_event => Some(event),
                        _ = timer => None,
                    }
                };
                let stream_ended = matches!(event, Some(None));
                if event.is_none() || stream_ended {
                    if stream_ended {
                        // Wait out the interval so a server that keeps closing
                        // the stream isn't asked for it in a tight loop.
                        events = None;
                        (&mut timer).await;
                    }
                    timer = cx.background_executor().timer(WATCH_INTERVAL).fuse();
                }
                let keep_watching = this.update(cx, |this, cx| {
                    match event.flatten() {
                        Some(event) => {
                            if let Some(event) = event.log_err() {
                                this.handle_event(event, cx);
                            }
                        }
                        None => this.refresh(cx),
                    }
                    let keep_watching = this.needs_watching();
                    if !keep_watching {
                        this.watch_task = None;
                    }
                    keep_watching
                });
                if !keep_watching.unwrap_or(false) {
                    return;
                }
            }
        }));
    }

    fn handle_event(&mut self, event: ModelEvent, cx: &mut Context<Self>) {
        if let Some(progress) = event.download_progress() {
            self.downloads.insert(event.model, progress);
            cx.notify();
            return;
        }
        if event.is_download_failure() {
            self.error = Some(format!("The download of {} stopped.", event.model).into());
            cx.notify();
            self.refresh(cx);
        } else if event.changes_model_state() {
            self.refresh(cx);
        }
    }

    pub fn run(&mut self, action: ModelAction, model: String, cx: &mut Context<Self>) {
        if self.is_pending(&model) {
            return;
        }
        if action == ModelAction::Download && !is_valid_hub_download_id(&model) {
            self.set_error(
                format!("Couldn't download {model}: invalid Hugging Face model identifier."),
                cx,
            );
            return;
        }
        self.error = None;
        let connection = self.connection(cx);
        let task = cx.spawn({
            let model = model.clone();
            async move |this, cx| {
                let result = run_model_action(
                    connection.http_client.as_ref(),
                    &connection.api_url,
                    connection.api_key.as_deref(),
                    action,
                    &model,
                    &connection.headers,
                )
                .await;
                this.update(cx, |this, cx| {
                    if let Err(error) = result {
                        let verb = match action {
                            ModelAction::Download => "download",
                            ModelAction::Load => "start",
                            ModelAction::Unload => "stop",
                            ModelAction::Remove => "remove",
                        };
                        this.error = Some(format!("Couldn't {verb} {model}: {error:#}").into());
                    } else if action == ModelAction::Remove {
                        // Ollama's link to the file would keep it on the disk.
                        let uses_ollama = this.uses_engine(OtherEngine::Ollama);
                        cx.background_spawn(async move {
                            if cfg!(test) {
                                return;
                            }
                            if uses_ollama {
                                forget_removed_ollama_models().log_err();
                            } else {
                                forget_ollama_models().log_err();
                            }
                        })
                        .detach();
                    }
                    this.refresh(cx);
                    this.pending_actions.remove(&model);
                    cx.notify();
                })
                .ok();
            }
        });
        self.pending_actions.insert(model, task);
        if self.needs_watching() && self.watch_task.is_none() {
            self.watch(cx);
        }
        cx.notify();
    }

    pub fn engine_config(&self, cx: &App) -> Result<EngineConfig> {
        EngineConfig::new(
            &LlamaCppLanguageModelProvider::settings(cx).server,
            &self.api_url,
            self.api_key(),
        )
    }

    /// Starts the server unless one already answers.
    pub fn start_engine_when_offline(&mut self, cx: &mut Context<Self>) {
        if self.is_local() {
            self.start_when_offline = true;
            self.refresh(cx);
        }
    }

    /// Runs `llama-server` as set up on the Server tab. It stops when Zed quits.
    pub fn start_engine(&mut self, cx: &mut Context<Self>) {
        if self.is_local() && !self.owns_engine() {
            self.launch_engine(cx);
        }
    }

    pub fn stop_engine(&mut self, cx: &mut Context<Self>) {
        self.engine_task = None;
        self.models_to_load.clear();
        let Some(stop_task) = self.stop_running_process(cx) else {
            cx.notify();
            return;
        };
        cx.spawn(async move |this, cx| {
            stop_task.await;
            this.update(cx, |this, cx| this.refresh(cx)).ok();
        })
        .detach();
        cx.notify();
    }

    /// Restarts the server with the current settings and the same models in memory.
    pub fn restart_engine(&mut self, cx: &mut Context<Self>) {
        let loaded = self.loaded_models();
        if !loaded.is_empty() {
            self.models_to_load = loaded;
        }
        self.stop_running_process(cx);
        self.launch_engine(cx);
    }

    fn stop_running_process(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<futures::future::Shared<Task<()>>> {
        self.running_config = None;
        self.stop_gateway(cx);
        let mut process = self.engine_process.take()?;
        process.kill().log_err();
        self.engine = EngineState::Offline("The server is stopped.".into());
        self.downloads.clear();
        let previous_stop = self.stop_task.take();
        let stop_task = cx
            .background_spawn(async move {
                if let Some(previous_stop) = previous_stop {
                    previous_stop.await;
                }
                process.status().await.log_err();
            })
            .shared();
        self.stop_task = Some(stop_task.clone());
        Some(stop_task)
    }

    /// Stops the engine behind the gateway too, and lets go of the port.
    fn stop_gateway(&mut self, cx: &mut Context<Self>) {
        let Some((gateway, serve)) = self.gateway.take() else {
            return;
        };
        drop(serve);
        let previous_stop = self.stop_task.take();
        self.stop_task = Some(
            cx.background_spawn(async move {
                if let Some(previous_stop) = previous_stop {
                    previous_stop.await;
                }
                gateway.stop().await;
            })
            .shared(),
        );
    }

    fn launch_engine(&mut self, cx: &mut Context<Self>) {
        if let Some(pause) = &mut self.pause {
            pause.was_running = true;
            self.set_error("The server starts after the speed test.", cx);
            return;
        }
        self.error = None;
        let http_client = cx.http_client();
        let stop_task = self.stop_task.clone();
        let load_key = self.api_key_state.load_cached(
            self.api_url.clone(),
            |this: &mut Self| &mut this.api_key_state,
            self.credentials_provider.clone(),
            cx,
        );
        let fs = <dyn Fs>::global(cx);
        self.engine_task = Some(cx.spawn(async move |this, cx| {
            if let Some(stop_task) = stop_task {
                // The port is taken until any previous server process has exited.
                stop_task.await;
            }
            load_key.await.log_err();
            // Always protect Zed-managed local llama-server instances with a random API key
            // so browser tabs cannot invoke router endpoints (/models, /v1/chat/completions) via CORS.
            let needs_generated_key = this
                .read_with(cx, |this, _| {
                    this.is_local()
                        && this
                            .api_key()
                            .is_none_or(|key| key.trim().is_empty())
                })
                .unwrap_or(false);
            if needs_generated_key {
                let generated_key = generate_api_key();
                let store_key = cx.update(|cx| {
                    LlamaCppLanguageModelProvider::set_api_key(generated_key, cx)
                });
                if let Err(error) = store_key.await {
                    this.update(cx, |this, cx| {
                        this.engine_task = None;
                        this.models_to_load.clear();
                        this.set_error(
                            format!(
                                "Couldn't store an API key for llama-server in the keychain: {error:#}"
                            ),
                            cx,
                        );
                    })
                    .ok();
                    return;
                }
                if let Ok(reload_key) = this.update(cx, |this, cx| {
                    this.api_key_state =
                        ApiKeyState::new(this.api_url.clone(), API_KEY_ENV_VAR.clone());
                    this.api_key_state.load_if_needed(
                        this.api_url.clone(),
                        |this: &mut Self| &mut this.api_key_state,
                        this.credentials_provider.clone(),
                        cx,
                    )
                }) {
                    reload_key.await.log_err();
                }
            }
            let result = async {
                let config = this.read_with(cx, |this, cx| this.engine_config(cx))??;
                cx.background_spawn(async move {
                    let prepared = config.prepare(fs.as_ref()).await?;
                    let gateway = config.open_gateway(http_client).await?;
                    anyhow::Ok((prepared, gateway, config))
                })
                .await
            }
            .await;
            this.update(cx, |this, cx| {
                this.engine_task = None;
                let result = result.and_then(|(prepared, gateway, config)| {
                    let port = gateway.as_ref().map(|gateway| gateway.llama_port);
                    Ok((config.spawn(&prepared, port)?, gateway, config))
                });
                match result {
                    Ok((process, gateway, config)) => {
                        this.engine_process = Some(process);
                        this.gateway = gateway.map(|prepared| {
                            (prepared.gateway, cx.background_spawn(prepared.serve))
                        });
                        this.running_config = Some(config);
                        if this.watch_task.is_none() {
                            this.watch(cx);
                        }
                    }
                    Err(error) => {
                        this.models_to_load.clear();
                        this.error = Some(format!("{error:#}").into());
                    }
                }
                cx.notify();
            })
            .ok();
        }));
        cx.notify();
    }

    /// Stores the key in the system keychain, for the provider and this store.
    pub fn set_api_key(&mut self, api_key: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        let stored = LlamaCppLanguageModelProvider::set_api_key(api_key, cx);
        cx.spawn(async move |this, cx| {
            stored.await?;
            this.update(cx, |this, cx| {
                this.retry(cx);
                if this.owns_engine() {
                    // The running server only accepts the previous key.
                    this.restart_engine(cx);
                }
            })
        })
    }

    /// Points Zed at another server. The key is stored under the new address
    /// before the address changes, so it can't end up under the old one.
    pub fn connect_to(
        &mut self,
        api_url: String,
        api_key: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if api_url == self.api_url.as_ref() {
            return match api_key {
                Some(api_key) => self.set_api_key(api_key, cx),
                None => {
                    self.retry(cx);
                    Task::ready(Ok(()))
                }
            };
        }
        let credentials_provider = self.credentials_provider.clone();
        cx.spawn(async move |_, cx| {
            if let Some(api_key) = api_key {
                credentials_provider
                    .write_credentials(&api_url, "Bearer", api_key.as_bytes(), cx)
                    .await
                    .context("Couldn't store the API key")?;
            }
            cx.update(|cx| {
                update_llama_cpp_settings(cx, |settings| settings.api_url = Some(api_url))
            });
            Ok(())
        })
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

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Gpu {
    pub name: SharedString,
    /// Absent when the GPU shares the computer's memory.
    pub memory: Option<u64>,
    pub used_memory: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Hardware {
    pub total_memory: u64,
    pub used_memory: u64,
    pub gpu: Option<Gpu>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fit {
    Fits,
    Tight,
    TooBig,
}

impl Hardware {
    /// Estimates whether a model of this size runs well: in GPU memory with
    /// headroom for the system, or in half of the memory when that is shared
    /// or the GPU's memory is unknown.
    pub fn fit(&self, model_size: u64) -> Fit {
        let needed = model_size
            .saturating_add(model_size / 10)
            .saturating_add(GIB);
        let (comfortable, limit) = match self.gpu.as_ref().and_then(|gpu| gpu.memory) {
            Some(gpu_memory) => {
                let comfortable = gpu_memory / 100 * 85;
                let limit = comfortable.saturating_add(self.total_memory / 100 * 75);
                (comfortable, limit)
            }
            None => (self.total_memory / 2, self.total_memory / 100 * 85),
        };
        if needed <= comfortable {
            Fit::Fits
        } else if needed <= limit {
            Fit::Tight
        } else {
            Fit::TooBig
        }
    }
}

pub(crate) async fn detect_nvidia_gpu() -> Option<Gpu> {
    let output = new_command(nvidia_smi_program())
        .args([
            "--query-gpu=memory.total,memory.used,name",
            "--format=csv,noheader,nounits",
        ])
        .kill_on_drop(true)
        .output()
        .await
        // Computers without an NVIDIA GPU don't have this tool.
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_nvidia_smi(&String::from_utf8_lossy(&output.stdout))
}

fn parse_nvidia_smi(output: &str) -> Option<Gpu> {
    let mut gpus = output.lines().filter_map(|line| {
        let mut fields = line.splitn(3, ',').map(str::trim);
        let mut bytes = || {
            let field = fields.next()?;
            if let Ok(mebibytes) = field.parse::<u64>() {
                Some(Some(mebibytes.saturating_mul(1024 * 1024)))
            } else if field.starts_with('[') && field.ends_with(']') {
                // Unified-memory GPUs report `[N/A]` or `[Not Supported]`.
                Some(None)
            } else {
                None
            }
        };
        let (memory, used_memory) = (bytes()?, bytes()?);
        let name = fields.next().filter(|name| !name.is_empty())?;
        Some((
            SharedString::from(name.to_string()),
            memory,
            used_memory.unwrap_or(0),
        ))
    });
    let (name, mut memory, mut used_memory) = gpus.next()?;
    for (_, other_memory, other_used_memory) in gpus {
        used_memory = used_memory.saturating_add(other_used_memory);
        memory = memory
            .zip(other_memory)
            .map(|(memory, other)| memory.saturating_add(other));
    }
    Some(Gpu {
        name,
        memory,
        used_memory,
    })
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct HubModel {
    pub id: String,
    #[serde(default)]
    pub gguf: Option<HubModelFacts>,
    #[serde(default)]
    pub downloads: Option<u64>,
    /// `false`, or how access is granted.
    #[serde(default)]
    gated: Option<serde_json::Value>,
    #[serde(default)]
    pipeline_tag: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
pub(crate) struct HubModelFacts {
    /// The number of parameters.
    #[serde(default)]
    pub total: Option<u64>,
    #[serde(default)]
    pub architecture: Option<String>,
    #[serde(default)]
    pub context_length: Option<u64>,
}

impl HubModel {
    pub fn is_gated(&self) -> bool {
        self.gated
            .as_ref()
            .is_some_and(|gated| !gated.is_null() && *gated != serde_json::Value::Bool(false))
    }

    fn can_chat(&self) -> bool {
        self.pipeline_tag.as_deref().is_none_or(|tag| {
            matches!(
                tag,
                "text-generation"
                    | "image-text-to-text"
                    | "audio-text-to-text"
                    | "video-text-to-text"
                    | "any-to-any"
            )
        })
    }

    /// The approximate size at Q4_K_M, about 0.61 bytes per parameter.
    pub fn estimated_size(&self) -> Option<u64> {
        let parameters = self.gguf.as_ref()?.total?;
        Some(parameters / 100 * 61)
    }
}

/// One quantization of a model, possibly split over several files.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelVersion {
    pub tag: String,
    pub size: u64,
}

pub(crate) fn is_hub_repository(name: &str) -> bool {
    name.split_once('/').is_some_and(|(user, repository)| {
        !user.is_empty()
            && user.len() <= 64
            && !repository.is_empty()
            && repository.len() <= 96
            && !repository.contains('/')
            && !repository.ends_with(".gguf")
            && !user.starts_with('.')
            && !user.ends_with('.')
            && !repository.starts_with('.')
            && !repository.ends_with('.')
            && !name.contains("..")
            && name.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '/' | '-' | '_' | '.')
            })
    })
}

pub(crate) fn is_valid_hub_download_id(model: &str) -> bool {
    model.rsplit_once(':').is_some_and(|(repository, tag)| {
        is_hub_repository(repository)
            && !tag.is_empty()
            && tag.len() <= 48
            && !tag.starts_with('.')
            && !tag.contains("..")
            && tag.chars().all(|character| {
                character.is_ascii_alphanumeric() || matches!(character, '_' | '-' | '.')
            })
    })
}

async fn get_json<T: for<'a> Deserialize<'a>>(client: &dyn HttpClient, url: &Url) -> Result<T> {
    let mut response = client
        .get(url.as_str(), AsyncBody::default(), true)
        .await
        .context("Couldn't reach Hugging Face")?;
    let mut body_bytes = Vec::new();
    response
        .body_mut()
        .take(MAX_HUB_JSON_BYTES + 1)
        .read_to_end(&mut body_bytes)
        .await?;
    anyhow::ensure!(
        body_bytes.len() as u64 <= MAX_HUB_JSON_BYTES,
        "Hugging Face response exceeded maximum allowed size"
    );
    anyhow::ensure!(
        response.status().is_success(),
        "Hugging Face answered with {}",
        response.status()
    );
    serde_json::from_slice(&body_bytes).context("Couldn't read the answer from Hugging Face")
}

pub(crate) async fn search_hub(client: &dyn HttpClient, query: &str) -> Result<Vec<HubModel>> {
    let mut url = Url::parse(HUGGING_FACE_URL)?.join("api/models")?;
    url.query_pairs_mut()
        .append_pair("filter", "gguf")
        .append_pair("sort", "trendingScore")
        .append_pair("limit", HUB_RESULT_LIMIT)
        .append_pair("expand[]", "gguf")
        .append_pair("expand[]", "downloads")
        .append_pair("expand[]", "gated")
        .append_pair("expand[]", "pipeline_tag");
    if !query.is_empty() {
        url.query_pairs_mut().append_pair("search", query);
    }
    let mut models = get_json::<Vec<HubModel>>(client, &url).await?;
    models.retain(HubModel::can_chat);
    Ok(models)
}

pub(crate) async fn fetch_versions(
    client: &dyn HttpClient,
    repository: &str,
) -> Result<Vec<ModelVersion>> {
    let Some((user, repo)) = repository
        .split_once('/')
        .filter(|_| is_hub_repository(repository))
    else {
        anyhow::bail!("The model has an invalid name");
    };
    let mut url = Url::parse(HUGGING_FACE_URL)?;
    url.path_segments_mut()
        .map_err(|_| anyhow::anyhow!("Invalid Hugging Face base URL"))?
        .extend(["api", "models", user, repo, "tree", "main"]);
    url.query_pairs_mut().append_pair("recursive", "true");
    Ok(versions_from_files(
        &get_json::<Vec<HubFile>>(client, &url).await?,
    ))
}

#[derive(Debug, Deserialize)]
struct HubFile {
    path: String,
    #[serde(default)]
    size: u64,
}

/// Groups a repository's files the way llama.cpp resolves `user/repo:TAG`: the
/// tag is the last part of the file name, and add-on files are not models.
fn versions_from_files(files: &[HubFile]) -> Vec<ModelVersion> {
    let mut versions = Vec::<(String, ModelVersion)>::new();
    for file in files {
        let Some(stem) = file.path.strip_suffix(".gguf") else {
            continue;
        };
        let name = stem.rsplit('/').next().unwrap_or(stem);
        if ["imatrix", "mmproj", "mtp-", "dflash-", "eagle3-", "dspark-"]
            .iter()
            .any(|add_on| name.contains(add_on))
        {
            continue;
        }
        let model = strip_shard_suffix(stem);
        let Some((_, tag)) = model.rsplit_once(['-', '.']) else {
            continue;
        };
        if tag.is_empty()
            || !tag
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || character == '_')
        {
            continue;
        }
        let tag = tag.to_ascii_uppercase();
        match versions.iter_mut().find(|(_, version)| version.tag == tag) {
            Some((existing_model, version)) if existing_model == model => {
                version.size = version.size.saturating_add(file.size);
            }
            // llama.cpp picks the first model with a tag, so others can't be chosen.
            Some(_) => {}
            None => versions.push((
                model.to_string(),
                ModelVersion {
                    tag,
                    size: file.size,
                },
            )),
        }
    }
    let mut versions = versions
        .into_iter()
        .map(|(_, version)| version)
        .collect::<Vec<_>>();
    versions.sort_by_key(|version| version.size);
    versions
}

/// Removes the `-00001-of-00003` that marks one file of a split model.
fn strip_shard_suffix(stem: &str) -> &str {
    let is_number = |part: &str| part.len() == 5 && part.bytes().all(|byte| byte.is_ascii_digit());
    stem.rsplit_once("-of-")
        .filter(|(_, count)| is_number(count))
        .and_then(|(rest, _)| rest.rsplit_once('-'))
        .filter(|(_, index)| is_number(index))
        .map_or(stem, |(model, _)| model)
}

/// Picks Q4_K_M when it runs here, else the closest version that does.
pub(crate) fn default_version<'a>(
    versions: &'a [ModelVersion],
    hardware: Option<&Hardware>,
) -> Option<&'a ModelVersion> {
    let runnable = versions
        .iter()
        .filter(|version| hardware.is_none_or(|hardware| hardware.fit(version.size) != Fit::TooBig))
        .collect::<Vec<_>>();
    runnable
        .iter()
        .find(|version| version.tag == "Q4_K_M")
        .or_else(|| {
            runnable
                .iter()
                .find(|version| version.tag.starts_with("Q4"))
        })
        .or_else(|| {
            runnable
                .iter()
                .min_by_key(|version| quantization_bits(&version.tag).abs_diff(4))
        })
        .copied()
        .or_else(|| versions.first())
}

fn quantization_bits(tag: &str) -> u32 {
    tag.chars()
        .find_map(|character| character.to_digit(10))
        .unwrap_or(16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, size: u64) -> HubFile {
        HubFile {
            path: path.into(),
            size,
        }
    }

    fn version(tag: &str, size: u64) -> ModelVersion {
        ModelVersion {
            tag: tag.into(),
            size,
        }
    }

    #[test]
    fn versions_follow_llama_cpp_tags() {
        let versions = versions_from_files(&[
            file("README.md", 1),
            file("mmproj-F16.gguf", 2),
            file("imatrix_unsloth.gguf", 2),
            file("Model-8B-Q4_K_M.gguf", 40),
            file("Model-8B-UD-Q4_K_XL.gguf", 50),
            file("other/Different-Q4_K_M.gguf", 999),
            file("BF16/Model-8B-BF16-00001-of-00002.gguf", 100),
            file("BF16/Model-8B-BF16-00002-of-00002.gguf", 60),
            file("model.q2_k.gguf", 20),
            file("plain.gguf", 5),
        ]);
        assert_eq!(
            versions,
            [
                version("Q2_K", 20),
                version("Q4_K_M", 40),
                version("Q4_K_XL", 50),
                version("BF16", 160),
            ]
        );
    }

    #[test]
    fn fit_depends_on_gpu_and_shared_memory() {
        let shared = Hardware {
            total_memory: 128 * GIB,
            used_memory: 0,
            gpu: Some(Gpu {
                name: "Shared".into(),
                memory: None,
                used_memory: 0,
            }),
        };
        assert_eq!(shared.fit(49 * GIB), Fit::Fits);
        assert_eq!(shared.fit(80 * GIB), Fit::Tight);
        assert_eq!(shared.fit(120 * GIB), Fit::TooBig);

        let separate = Hardware {
            total_memory: 64 * GIB,
            used_memory: 0,
            gpu: Some(Gpu {
                name: "Separate".into(),
                memory: Some(16 * GIB),
                used_memory: 0,
            }),
        };
        assert_eq!(separate.fit(10 * GIB), Fit::Fits);
        assert_eq!(separate.fit(14 * GIB), Fit::Tight);
        assert_eq!(separate.fit(20 * GIB), Fit::Tight);
        assert_eq!(separate.fit(42 * GIB), Fit::Tight);
        assert_eq!(separate.fit(60 * GIB), Fit::TooBig);

        let more_vram_than_ram = Hardware {
            total_memory: 16 * GIB,
            used_memory: 0,
            gpu: Some(Gpu {
                name: "Big GPU".into(),
                memory: Some(24 * GIB),
                used_memory: 0,
            }),
        };
        assert_eq!(more_vram_than_ram.fit(17 * GIB), Fit::Fits);
        assert_eq!(more_vram_than_ram.fit(24 * GIB), Fit::Tight);
        assert_eq!(more_vram_than_ram.fit(32 * GIB), Fit::TooBig);

        let cpu_only = Hardware {
            total_memory: 32 * GIB,
            used_memory: 0,
            gpu: None,
        };
        assert_eq!(cpu_only.fit(10 * GIB), Fit::Fits);
        assert_eq!(cpu_only.fit(20 * GIB), Fit::Tight);
        assert_eq!(cpu_only.fit(28 * GIB), Fit::TooBig);
    }

    #[test]
    fn default_version_prefers_q4_that_fits() {
        let versions = [
            version("Q2_K", 20 * GIB),
            version("Q4_K_S", 38 * GIB),
            version("Q4_K_M", 40 * GIB),
            version("Q8_0", 80 * GIB),
        ];
        let hardware = |total_memory| Hardware {
            total_memory,
            used_memory: 0,
            gpu: None,
        };
        let tag_for = |hardware: Option<&Hardware>| {
            default_version(&versions, hardware).map(|version| version.tag.as_str())
        };
        assert_eq!(tag_for(None), Some("Q4_K_M"));
        assert_eq!(tag_for(Some(&hardware(128 * GIB))), Some("Q4_K_M"));
        assert_eq!(tag_for(Some(&hardware(32 * GIB))), Some("Q2_K"));
        assert_eq!(tag_for(Some(&hardware(4 * GIB))), Some("Q2_K"));
        assert_eq!(default_version(&[], None), None);
    }

    #[test]
    fn nvidia_memory_may_be_shared_or_split() {
        assert_eq!(
            parse_nvidia_smi("16376, 1024, NVIDIA GeForce RTX 4080 SUPER\n"),
            Some(Gpu {
                name: "NVIDIA GeForce RTX 4080 SUPER".into(),
                memory: Some(16376 * 1024 * 1024),
                used_memory: GIB,
            })
        );
        assert_eq!(
            parse_nvidia_smi("[N/A], [N/A], NVIDIA N1X\n"),
            Some(Gpu {
                name: "NVIDIA N1X".into(),
                memory: None,
                used_memory: 0,
            })
        );
        assert_eq!(
            parse_nvidia_smi("1024, 0, A\n1024, 0, B\n").and_then(|gpu| gpu.memory),
            Some(2 * GIB)
        );
        assert_eq!(parse_nvidia_smi("no devices were found"), None);
        assert_eq!(parse_nvidia_smi("Error, failed, driver not found"), None);
    }

    #[test]
    fn only_loopback_servers_are_local() {
        for url in [
            "http://localhost:8080",
            "http://127.0.0.1:18080",
            "http://[::1]:8080",
        ] {
            assert!(is_local_url(url), "{url}");
        }
        for url in ["http://192.168.1.20:8080", "https://example.test", "nope"] {
            assert!(!is_local_url(url), "{url}");
        }
    }

    #[test]
    fn hub_models_tolerate_missing_fields() {
        let models: Vec<HubModel> = serde_json::from_value(serde_json::json!([
            { "id": "a/b" },
            { "id": "c/d", "gated": "manual", "pipeline_tag": "text-to-image" },
            { "id": "e/f", "gated": false, "gguf": { "total": 1000, "architecture": "qwen" } }
        ]))
        .expect("hub models");
        assert!(!models[0].is_gated() && models[0].can_chat());
        assert_eq!(models[0].estimated_size(), None);
        assert!(models[1].is_gated() && !models[1].can_chat());
        assert!(!models[2].is_gated());
        assert_eq!(models[2].estimated_size(), Some(610));
    }

    #[test]
    fn hub_repository_and_download_id_reject_path_traversal() {
        assert!(is_hub_repository("unsloth/Qwen3.5-2B-GGUF"));
        assert!(is_valid_hub_download_id("unsloth/Qwen3.5-2B-GGUF:Q4_K_M"));

        for invalid_repo in [
            "user/..",
            "user/.",
            "../repo",
            "./repo",
            "user/.hidden",
            "user/repo.",
            "user..name/repo",
            "user/repo/sub",
            "user/model.gguf",
        ] {
            assert!(!is_hub_repository(invalid_repo), "{invalid_repo}");
        }

        for invalid_id in [
            "user/..:Q4_K_M",
            "unsloth/Qwen3.5-2B-GGUF:",
            "unsloth/Qwen3.5-2B-GGUF:../evil",
            "unsloth/Qwen3.5-2B-GGUF:Q4/evil",
            "../local.gguf:Q4_K_M",
        ] {
            assert!(!is_valid_hub_download_id(invalid_id), "{invalid_id}");
        }
    }
}
