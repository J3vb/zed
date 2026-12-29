use crate::{
    Controller, HOST_KEY, Hosting, Mode, PASSWORD_KEY, identity, open_projects, read_secret,
    write_secret,
};
use agent_ui::LocalAgentsPage;
use anyhow::{Context as _, Result, ensure};
use gpui::{AppContext as _, Context, Task};
use personal_network::{Event, Registry, SharedProject};
use personal_power::{SessionMonitor, validate_private_ipv4};
use personal_transport::{Listener, Password};
use second_brain_ui::SecondBrainStore;
use std::net::SocketAddrV4;
use util::ResultExt as _;
use uuid::Uuid;
use workspace::shutdown;
use zeroize::Zeroizing;

impl Controller {
    pub(super) fn start(&mut self, password: Zeroizing<String>, cx: &mut Context<Self>) {
        if self.busy
            || self.backups.running
            || self.hosting.is_some()
            || self.preferences.mode != Mode::Server
        {
            return;
        }
        if let Err(error) = self.journal() {
            return self.fail(error, cx);
        }
        self.error = None;
        self.busy = true;
        self.start_generation += 1;
        let generation = self.start_generation;
        let preferences = self.preferences.clone();
        let directory = self.directory.clone();
        let mut available = open_projects(cx);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let mut sharing_notes = false;
            let build = async {
                let address: SocketAddrV4 = preferences.address.trim().parse().context(
                    "Enter the private laptop address and port, for example 192.168.1.5:7443.",
                )?;
                ensure!(address.port() != 0, "Choose a fixed port.");
                ensure!(
                    !preferences.shares.is_empty(),
                    "Choose at least one open project to share."
                );
                let mut selected = Vec::new();
                for (id, rights) in &preferences.shares {
                    let local = available
                        .remove(id)
                        .context("Open every selected project on the laptop first.")?;
                    selected.push((
                        SharedProject {
                            id: id.clone(),
                            name: local.name.clone(),
                            rights: *rights,
                        },
                        local,
                    ));
                }
                let network = cx
                    .background_spawn(async move { validate_private_ipv4(*address.ip()) })
                    .await?;
                let (identity, created) = identity(HOST_KEY, cx).await?;
                let pin = identity.pin();
                let identity_bytes = hex::decode(&pin)?;
                let record_id = Uuid::from_slice(
                    identity_bytes
                        .get(..16)
                        .context("Invalid server identity")?,
                )?;
                let registry = cx
                    .background_spawn(async move { Registry::open(&directory, record_id, created) })
                    .await?;
                let changing = !password.is_empty();
                let verifier = if changing {
                    cx.background_spawn(async move { Password::new(&password) })
                        .await?
                } else {
                    let bytes = read_secret(PASSWORD_KEY, cx)
                        .await?
                        .context("Choose a server password before starting.")?;
                    Password::from_secret(&bytes)?
                };
                if preferences.checkpoint_before_share && !preferences.backup.as_os_str().is_empty()
                {
                    let plan = cx.update(|cx| crate::backup::plan(&preferences, cx))?;
                    let second = preferences.second_destination.clone();
                    let checkpoint = crate::backup::save(
                        plan,
                        second,
                        personal_backup::BackupReason::BeforeSwitch,
                        cx,
                    )
                    .await
                    .context(
                        "Could not verify the pre-sharing backup. Check Backups before starting.",
                    )?;
                    this.update(cx, |state, cx| {
                        let verified = state.backups.record(checkpoint);
                        cx.notify();
                        verified
                    })??;
                }
                cx.update(LocalAgentsPage::preflight_personal_server)
                    .await?;
                let monitor = SessionMonitor::new()?;
                let current = cx
                    .background_spawn(async move { validate_private_ipv4(*address.ip()) })
                    .await?;
                ensure!(
                    network == current,
                    "The network changed while starting. Check the laptop address."
                );
                let listener = Listener::bind(address, &identity, &verifier)?;
                if changing {
                    write_secret(PASSWORD_KEY, Zeroizing::new(verifier.secret_bytes()), cx).await?;
                }
                let hosting = cx.update(|cx| {
                    Hosting::new(listener, registry, selected, pin, network, monitor, cx)
                })?;
                if preferences.shares.values().any(|rights| rights.notes) {
                    cx.update(|cx| {
                        SecondBrainStore::global(cx).update(cx, |store, cx| store.start_sharing(cx))
                    })
                    .await?;
                    sharing_notes = true;
                }
                this.update(cx, |state, cx| {
                    ensure!(
                        generation == state.start_generation
                            && state.preferences.mode == Mode::Server,
                        "Server start cancelled"
                    );
                    state.journal()?.record(Event::Started, None, None)?;
                    LocalAgentsPage::set_personal_server_running(true, cx)?;
                    state.hosting = Some(hosting);
                    crate::coordinator::bind_shared(state, cx);
                    state.preferences.checkpoint_before_share = false;
                    state.schedule(cx);
                    state.save(cx);
                    Ok::<_, anyhow::Error>(())
                })??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            if build.is_err()
                && sharing_notes
                && this
                    .read_with(cx, |state, _| state.hosting.is_none())
                    .unwrap_or(false)
            {
                cx.update(|cx| {
                    SecondBrainStore::global(cx).update(cx, |store, _| store.stop_sharing());
                });
            }
            this.update(cx, |state, cx| {
                state.busy = false;
                if let Err(error) = build {
                    state.fail(error, cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    pub(super) fn resume(&mut self, automatic: bool, cx: &mut Context<Self>) {
        if self.busy || self.preferences.mode != Mode::Server {
            return;
        }
        let Some(host) = self.hosting.as_mut().filter(|host| !host.server.online()) else {
            return;
        };
        host.resume_on_unlock = false;
        if automatic && !host.network_matches() {
            host.notice = Some(
                "The network changed. Check this laptop’s network before resuming sharing.".into(),
            );
            cx.notify();
            return;
        }
        let address = self.preferences.address.clone();
        let pin = host.pin.clone();
        let instance = host.instance;
        self.busy = true;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                let address: SocketAddrV4 = address.trim().parse()?;
                ensure!(address.port() != 0, "Choose a fixed port.");
                let secret = read_secret(HOST_KEY, cx)
                    .await?
                    .context("The saved laptop identity is missing.")?;
                let identity = personal_transport::Identity::from_secret(&secret)?;
                ensure!(
                    pin == identity.pin(),
                    "The laptop identity changed. Check the original server first."
                );
                let verifier = read_secret(PASSWORD_KEY, cx)
                    .await?
                    .context("Missing server password.")?;
                let password = Password::from_secret(&verifier)?;
                cx.update(LocalAgentsPage::preflight_personal_server)
                    .await?;
                let network = cx
                    .background_spawn(async move { validate_private_ipv4(*address.ip()) })
                    .await?;
                let mut monitor = SessionMonitor::new()?;
                let status = monitor.poll()?;
                ensure!(
                    status.unlocked && !status.invalidated,
                    "Unlock this laptop before sharing."
                );
                this.update(cx, |state, cx| {
                    let host = state
                        .hosting
                        .as_mut()
                        .filter(|host| host.instance == instance)
                        .context("Sharing has stopped.")?;
                    ensure!(!host.server.online(), "Server already running.");
                    ensure!(
                        host.projects_unchanged(cx),
                        "Review the changed project folders and restart sharing."
                    );
                    ensure!(
                        !automatic || host.network_matches(),
                        "Check your network and resume sharing."
                    );
                    let listener = Listener::bind(address, &identity, &password)?;
                    state
                        .journal
                        .as_ref()
                        .context("Missing connection log")?
                        .record(Event::Started, None, None)?;
                    host.replace_environment(monitor, *address.ip(), network);
                    host.server.resume(listener);
                    cx.notify();
                    Ok::<_, anyhow::Error>(())
                })??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            this.update(cx, |state, cx| {
                state.busy = false;
                if let Err(error) = result {
                    if let Some(host) = &mut state.hosting {
                        host.notice = Some("Sharing is paused. Laptop tasks can continue.".into());
                    }
                    state.fail(error, cx);
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    pub(super) fn stop_if_unchanged(
        &mut self,
        reason: shutdown::Reason,
        approved: &[shutdown::ActiveThread],
        cx: &mut Context<Self>,
    ) -> Result<Option<Task<Result<()>>>> {
        if self
            .hosting
            .as_ref()
            .is_some_and(|host| !shutdown::covers(approved, &host.active(reason, cx)))
            || !shutdown::covers(approved, &personal_orchestrator_host::Host::active(cx))
        {
            return Ok(None);
        }
        self.start_generation += 1;
        self.desktop.disconnect(self.journal.as_ref())?;
        let coordinator = personal_orchestrator_host::Host::stop(cx);
        let Some(mut hosting) = self.hosting.take() else {
            return Ok(Some(coordinator));
        };
        self.busy = true;
        hosting.server.suspend();
        let stop = hosting.stop(reason, cx);
        cx.notify();
        Ok(Some(cx.spawn(async move |this, cx| {
            let (mut hosting, result) = stop.await;
            let result = result.and(coordinator.await);
            if let Err(error) = result {
                hosting.notice = Some(
                    "Sharing paused. Check task status and storage before stopping again.".into(),
                );
                this.update(cx, |state, cx| {
                    state.hosting = Some(hosting);
                    state.busy = false;
                    state.schedule(cx);
                    state.fail(&error, cx);
                })?;
                return Err(error);
            }
            drop(hosting);
            cx.update(|cx| {
                SecondBrainStore::global(cx).update(cx, |store, _| store.stop_sharing());
            });
            let model = cx.update(|cx| LocalAgentsPage::set_personal_server_running(false, cx));
            this.update(cx, |state, cx| {
                state.busy = false;
                cx.notify();
                state.journal()?.record(Event::Stopped, None, None)
            })??;
            model
        })))
    }
}
