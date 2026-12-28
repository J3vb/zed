use super::{
    EngineState, LocalModelStore, ModelState, PRIVATE_MODEL_LOCK, is_valid_hub_download_id,
    update_llama_cpp_settings,
};
use crate::local_engine::{EngineConfig, generate_api_key};
use anyhow::{Context as _, Result, anyhow, ensure};
use fs::Fs;
use futures::FutureExt as _;
use gpui::{App, AppContext as _, Context, Task};
use language_model::ApiKeyState;
use language_models::provider::llama_cpp::{API_KEY_ENV_VAR, LlamaCppLanguageModelProvider};
use llama_cpp::{ModelAction, run_model_action};
use util::ResultExt as _;

impl LocalModelStore {
    pub fn run(&mut self, action: ModelAction, model: String, cx: &mut Context<Self>) {
        if self.replacing_key || self.is_pending(&model) {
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
                    }
                    this.refresh(cx);
                    this.pending_actions.remove(&model);
                    cx.notify();
                })
                .ok();
            }
        });
        self.pending_actions.insert(model, task);
        cx.notify();
    }

    pub(super) fn engine_config(&self, cx: &App) -> Result<EngineConfig> {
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
        if self.connection_locked() {
            self.set_error(PRIVATE_MODEL_LOCK, cx);
            return;
        }
        if self.is_local() && !self.owns_engine() {
            self.launch_engine(cx);
        }
    }

    pub fn stop_engine(&mut self, cx: &mut Context<Self>) {
        if self.connection_locked() {
            self.set_error(PRIVATE_MODEL_LOCK, cx);
            return;
        }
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
        if self.connection_locked() {
            self.set_error(PRIVATE_MODEL_LOCK, cx);
            return;
        }
        let loaded = self
            .engine
            .entries()
            .iter()
            .filter(|entry| ModelState::of(entry) == ModelState::Loaded)
            .map(|entry| entry.id.clone())
            .collect::<Vec<_>>();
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
        self.verified_process = None;
        self.running_config = None;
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

    fn launch_engine(&mut self, cx: &mut Context<Self>) {
        self.error = None;
        self.key_replaced = false;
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
                let program = config.prepare(fs.as_ref()).await?;
                anyhow::Ok((program, config))
            }
            .await;
            this.update(cx, |this, cx| {
                this.engine_task = None;
                match result.and_then(|(program, config)| Ok((config.spawn(&program)?, config))) {
                    Ok((process, config)) => {
                        this.engine_process = Some(process);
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
        if self.connection_locked() {
            return Task::ready(Err(anyhow!(PRIVATE_MODEL_LOCK)));
        }
        self.key_replaced = false;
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
        if self.connection_locked() {
            return Task::ready(Err(anyhow!(PRIVATE_MODEL_LOCK)));
        }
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
        cx.spawn(async move |this, cx| {
            if let Some(api_key) = api_key {
                credentials_provider
                    .write_credentials(&api_url, "Bearer", api_key.as_bytes(), cx)
                    .await
                    .context("Couldn't store the API key")?;
            }
            this.read_with(cx, |this, cx| {
                ensure!(!this.connection_locked(), "{PRIVATE_MODEL_LOCK}");
                update_llama_cpp_settings(cx, |settings| settings.api_url = Some(api_url));
                Ok::<_, anyhow::Error>(())
            })??;
            Ok(())
        })
    }
}
