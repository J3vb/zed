use super::{Connection, EngineState, LocalModelStore, ModelState, WATCH_INTERVAL};
use crate::local_engine::{ProgramSource, last_log_line, log_path};
use anyhow::Result;
use futures::{FutureExt as _, StreamExt as _, future};
use gpui::{App, AppContext as _, Context};
use language_model::{ApiKeyState, LanguageModelRegistry};
use language_models::provider::llama_cpp::{
    API_KEY_ENV_VAR, LlamaCppLanguageModelProvider, PROVIDER_ID,
};
use llama_cpp::{ModelAction, ModelEntry, ModelEvent, get_models, stream_model_events};
use util::ResultExt as _;

impl LocalModelStore {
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

    pub(super) fn connection(&self, cx: &App) -> Connection {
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
        self.verified_process = None;
        self.running_config = None;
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
    pub(super) fn watch(&mut self, cx: &mut Context<Self>) {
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
}
