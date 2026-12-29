use anyhow::{Context as _, Result, anyhow, ensure};
use credentials_provider::CredentialsProvider;
use fs::Fs;
use futures::{AsyncReadExt as _, FutureExt as _};
use gpui::{App, Context, SharedString, Task, TaskExt as _};
use http_client::AsyncBody;
use language_models::{
    AllLanguageModelSettings, provider::llama_cpp::LlamaCppLanguageModelProvider,
};
use settings::{Settings as _, SettingsStore, update_settings_file_with_completion};
use std::time::{Duration, Instant};
use url::Url;

use super::{Connection, EngineState, GlobalLocalModelStore, LocalModelStore};
use crate::local_engine::{EngineConfig, ModelListener};

#[cfg(test)]
#[path = "local_personal_server_tests.rs"]
mod tests;

const PRIVATE_MODEL_HELP: &str = "In Local Agents → Server, choose This PC and use http://localhost or http://127.0.0.1 with the local llama.cpp port.";
const EXTERNAL_MODEL_HELP: &str = "In Local Agents → Server, start llama.cpp on This PC. If another program runs it, check that it listens only on 127.0.0.1, finish any work, stop it yourself, and let Zed start it so it can verify the port.";
pub(super) const PRIVATE_MODEL_LOCK: &str =
    "Stop the personal server in Settings → Network before changing the model connection.";

impl LocalModelStore {
    pub(super) fn block_unsafe_connection(
        &mut self,
        api_url: &SharedString,
        cx: &mut Context<Self>,
    ) -> bool {
        let network_enabled = LlamaCppLanguageModelProvider::settings(cx)
            .server
            .allow_network;
        if &self.api_url != api_url || network_enabled {
            self.key_replaced = false;
            self.verified_process = None;
            if self.personal_server_running {
                // The provider observes settings independently. Keep its effective address
                // local too, without writing over a concurrent settings file edit.
                let mut effective = AllLanguageModelSettings::from_settings(
                    cx.global::<SettingsStore>().merged_settings(),
                );
                effective.llama_cpp.api_url = self.api_url.to_string();
                effective.llama_cpp.server.allow_network = false;
                AllLanguageModelSettings::override_global(effective, cx);
                self.set_error(
                    "The personal server kept the local model connection. Restore This PC and turn off Allow other PCs in your settings before restarting.",
                    cx,
                );
                return true;
            }
            if self.replacing_key {
                return true;
            }
        }
        false
    }

    #[cfg(test)]
    pub fn simulate_stopped_model(&mut self) {
        self.listener_check = crate::local_engine::ListenerCheck::SimulatedStopped;
    }

    pub fn connection_locked(&self) -> bool {
        self.personal_server_running || self.replacing_key
    }

    pub fn direct_access(&self, cx: &App) -> bool {
        LlamaCppLanguageModelProvider::settings(cx)
            .server
            .allow_network
            || self
                .running_config
                .as_ref()
                .is_some_and(EngineConfig::allows_network)
    }

    fn managed_endpoint(&mut self, cx: &App) -> Result<(u16, u32)> {
        let port = managed_port(&self.api_url).context(PRIVATE_MODEL_HELP)?;
        ensure!(
            self.api_url == LlamaCppLanguageModelProvider::api_url(cx),
            "{PRIVATE_MODEL_HELP}"
        );
        ensure!(
            !self.replacing_key && self.engine_task.is_none(),
            "Wait for Local Agents → Server to finish starting or changing the key."
        );
        let process = self.engine_process.as_mut().context(EXTERNAL_MODEL_HELP)?;
        ensure!(
            matches!(process.try_status(), Ok(None)),
            "{EXTERNAL_MODEL_HELP}"
        );
        let running = self.running_config.as_ref().context(EXTERNAL_MODEL_HELP)?;
        ensure!(
            running.matches_connection(port, self.api_key_state.key(&self.api_url).as_deref()),
            "Check the port and key in Local Agents → Server. After all work finishes, restart llama.cpp there."
        );
        Ok((port, process.id()))
    }

    fn private_endpoint(&mut self, cx: &App) -> Result<(u16, u32)> {
        let (port, process_id) = self.managed_endpoint(cx)?;
        ensure!(
            !self.direct_access(cx),
            "The local model answered, but port {port} is shared. In Local Agents → Server, let work finish, press Stop, then turn off direct access and replace the key. Press Start and check again."
        );
        ensure!(
            self.api_key_variable().is_none(),
            "Remove the llama.cpp key from the environment, restart Zed, then save the key in Local Agents → Server."
        );
        if self.api_key().is_some() {
            require_keychain(cx)?;
        }
        Ok((port, process_id))
    }

    pub fn preflight_personal_server(cx: &mut App) -> Task<Result<()>> {
        if managed_port(&LlamaCppLanguageModelProvider::api_url(cx)).is_none() {
            return Task::ready(Err(anyhow!(PRIVATE_MODEL_HELP)));
        }
        let Some(store) = cx
            .try_global::<GlobalLocalModelStore>()
            .map(|global| global.0.clone())
        else {
            return Task::ready(Err(anyhow!(EXTERNAL_MODEL_HELP)));
        };
        store.update(cx, |this, cx| {
            this.verified_process = None;
            let (port, process_id) = match this.managed_endpoint(cx) {
                Ok(endpoint) => endpoint,
                Err(error) => return Task::ready(Err(error)),
            };
            let connection = this.connection(cx);
            let direct = this.direct_access(cx);
            let listener = ModelListener::Managed {
                process_id,
                allow_network: this.running_config.as_ref().is_some_and(EngineConfig::allows_network),
            };
            let listener_check = this.listener_check;
            let provider = this.credentials_provider.clone();
            cx.spawn(async move |this, cx| {
                listener_check.run(port, listener, cx).await?;
                if let Some(key) = &connection.api_key {
                    cx.update(|cx| require_keychain(cx))?;
                    verify_key(provider.as_ref(), &connection.api_url, key, cx).await?;
                }
                let mut timeout = cx.background_executor().timer(Duration::from_secs(5)).fuse();
                let mut probe = std::pin::pin!(probe_models(&connection, port).fuse());
                futures::select_biased! {
                    result = probe => result?,
                    _ = timeout => anyhow::bail!("The model did not respond within five seconds. Check Local Agents → Server and try again."),
                }
                this.update(cx, |this, cx| {
                    let endpoint = this.private_endpoint(cx)?;
                    ensure!(
                        endpoint == (port, process_id)
                            && this.api_url == connection.api_url
                            && this.api_key() == connection.api_key
                            && !direct,
                        "The model connection changed. Check Local Agents → Server again."
                    );
                    this.verified_process = Some((process_id, Instant::now()));
                    Ok(())
                })?
            })
        })
    }

    pub fn set_personal_server_running(running: bool, cx: &mut App) -> Result<()> {
        let Some(store) = cx
            .try_global::<GlobalLocalModelStore>()
            .map(|global| global.0.clone())
        else {
            ensure!(!running, "{EXTERNAL_MODEL_HELP}");
            return Ok(());
        };
        store.update(cx, |this, cx| {
            let verified = this.verified_process.take();
            if running {
                let (_, process_id) = this.private_endpoint(cx)?;
                ensure!(
                    verified.is_some_and(|(verified_id, time)| verified_id == process_id
                        && time.elapsed() <= Duration::from_secs(30)),
                    "Run the local model check again before starting the personal server."
                );
            }
            this.personal_server_running = running;
            cx.notify();
            Ok(())
        })
    }

    pub fn key_replaced(&self) -> bool {
        self.key_replaced
    }

    pub fn can_replace_shared_key(&self) -> bool {
        !self.connection_locked()
            && !self.owns_engine()
            && !self.start_when_offline
            && self.pending_actions.is_empty()
            && self.downloads.is_empty()
            && matches!(self.engine, EngineState::Offline(_))
            && self.api_key_variable().is_none()
            && managed_port(&self.api_url).is_some()
    }

    pub fn replace_shared_key(
        &mut self,
        address: SharedString,
        key: String,
        cx: &mut Context<Self>,
    ) {
        if !self.can_replace_shared_key()
            || address != self.api_url
            || address != LlamaCppLanguageModelProvider::api_url(cx)
        {
            self.set_error(
                "Check the model address and stop llama.cpp after all work finishes.",
                cx,
            );
            return;
        }
        if let Err(error) = require_keychain(cx) {
            self.set_error(error.to_string(), cx);
            return;
        }
        self.replacing_key = true;
        self.key_replaced = false;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = replace_key_after_stop(&this, &address, key, cx).await;
            this.update(cx, |this, cx| {
                this.replacing_key = false;
                this.key_replaced =
                    result.is_ok() && this.api_url == address && !this.direct_access(cx);
                if let Err(error) = result {
                    this.set_error(error.to_string(), cx);
                }
                this.retry(cx);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }
}

async fn replace_key_after_stop(
    store: &gpui::WeakEntity<LocalModelStore>,
    address: &SharedString,
    key: String,
    cx: &mut gpui::AsyncApp,
) -> Result<()> {
    let port = managed_port(address).context(PRIVATE_MODEL_HELP)?;
    let listener_check = store.read_with(cx, |store, _| store.listener_check)?;
    listener_check.run(port, ModelListener::Stopped, cx).await?;

    let saved = cx.update(|cx| {
        ensure!(
            &LlamaCppLanguageModelProvider::api_url(cx) == address,
            "The model address changed. Check Local Agents → Server and try again."
        );
        Ok::<_, anyhow::Error>(update_settings_file_with_completion(
            <dyn Fs>::global(cx),
            cx,
            |settings, _| {
                settings
                    .language_models
                    .get_or_insert_default()
                    .llama_cpp
                    .get_or_insert_default()
                    .server
                    .get_or_insert_default()
                    .allow_network = Some(false);
            },
        ))
    })?;
    saved
        .await
        .context("Could not save the model settings. Retry in Local Agents.")?
        .map_err(|_| anyhow!("Could not turn off Allow other PCs. Check your user settings."))?;

    let (stored, provider) = store.update(cx, |store, cx| {
        ensure!(
            &store.api_url == address
                && &LlamaCppLanguageModelProvider::api_url(cx) == address
                && !store.direct_access(cx)
                && !store.owns_engine()
                && matches!(store.engine, EngineState::Offline(_)),
            "The model connection changed. Check Allow other PCs and replace the key again."
        );
        let stored = LlamaCppLanguageModelProvider::set_api_key(key.clone(), cx);
        Ok::<_, anyhow::Error>((stored, store.credentials_provider.clone()))
    })??;
    stored.await.map_err(|_| {
        anyhow!("Direct access is off. Unlock the system keychain and replace the model key again.")
    })?;
    // The provider may log a keychain failure while retaining the new key in memory.
    verify_key(provider.as_ref(), address, &key, cx).await
}

fn require_keychain(cx: &App) -> Result<()> {
    use release_channel::ReleaseChannel;
    ensure!(
        !cfg!(debug_assertions)
            || ReleaseChannel::try_global(cx) != Some(ReleaseChannel::Dev)
            || std::env::var("ZED_DEVELOPMENT_USE_KEYCHAIN").is_ok_and(|value| !value.is_empty()),
        "Restart development Zed with ZED_DEVELOPMENT_USE_KEYCHAIN=1 to use the system keychain."
    );
    Ok(())
}

async fn verify_key(
    provider: &dyn CredentialsProvider,
    url: &str,
    expected: &str,
    cx: &gpui::AsyncApp,
) -> Result<()> {
    let stored = language_model::read_credentials(provider, url, cx)
        .await
        .map_err(|_| anyhow!("Unlock the system keychain and retry the model check."))?;
    ensure!(
        !expected.trim().is_empty() && stored.is_some_and(|(_, key)| key == expected.as_bytes()),
        "Save the model key in the system keychain from Local Agents → Server and check again."
    );
    Ok(())
}

fn managed_port(address: &str) -> Option<u16> {
    let url = Url::parse(address).ok()?;
    let port = url.port_or_known_default().filter(|port| *port > 0)?;
    (url.scheme() == "http"
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1"))
        && url.username().is_empty()
        && url.password().is_none()
        && url.path() == "/"
        && url.query().is_none()
        && url.fragment().is_none()
        && address.trim_end_matches('/') == url.origin().ascii_serialization())
    .then_some(port)
}

async fn probe_models(connection: &Connection, port: u16) -> Result<()> {
    ensure!(
        connection.http_client.proxy().is_none(),
        "Use a direct connection to the local model. Check the proxy in Settings → Network."
    );
    use http_client::{HttpRequestExt as _, RedirectPolicy, Request, RequestBuilderExt as _};
    let failed = || {
        anyhow!(
            "The local model did not answer on port {port}. Check the key and press Retry in Local Agents → Server."
        )
    };
    let request = Request::get(format!("http://127.0.0.1:{port}/v1/models"))
        .follow_redirects(RedirectPolicy::NoFollow)
        .header("Accept", "application/json")
        .when_some(connection.api_key.as_deref(), |request, key| {
            request.header("Authorization", format!("Bearer {key}"))
        })
        .extra_headers(&connection.headers)
        .body(AsyncBody::default())
        .map_err(|_| failed())?;
    let response = connection
        .http_client
        .send(request)
        .await
        .map_err(|_| failed())?;
    ensure!(response.status().is_success(), failed());
    const MAX_RESPONSE_SIZE: u64 = 4 * 1024 * 1024;
    let mut bytes = Vec::new();
    response
        .into_body()
        .take(MAX_RESPONSE_SIZE + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(|_| failed())?;
    ensure!(bytes.len() as u64 <= MAX_RESPONSE_SIZE, failed());
    let models =
        serde_json::from_slice::<llama_cpp::ListModelsResponse>(&bytes).map_err(|_| failed())?;
    ensure!(
        models
            .data
            .iter()
            .any(|entry| !entry.id.trim().is_empty() && entry.is_downloaded()),
        "Install a model in Local Agents → Models, then check the connection again."
    );
    Ok(())
}
