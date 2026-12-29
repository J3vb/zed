use super::{Controller, Hosting};
use agent::personal_host::PersonalHost;
use agent_ui::LocalAgentsPage;
use anyhow::{Result, ensure};
use gpui::{App, AppContext as _, Context, Task};
use personal_network::{Event, Journal};
use personal_power::{
    PowerManager, PowerStatus, PrivateNetwork, SessionMonitor, SessionStatus, validate_private_ipv4,
};
use std::{
    net::Ipv4Addr,
    time::{Duration, Instant},
};
use util::ResultExt as _;
use uuid::Uuid;
use voice_chat::{
    LISTENING_SAMPLE_RATE, LocalVoiceEngine, VoiceEngine, VoiceEventSender, VoiceModels,
};

pub(super) trait Environment {
    fn session(&mut self) -> Result<SessionStatus>;
    fn power(&mut self, working: bool, battery: bool) -> Result<PowerStatus>;
    fn network_matches(&self) -> bool;
    fn health(&self, cx: &mut App) -> Task<Result<(), Event>>;
    fn model_allowed(&self, host: &PersonalHost, thread: &str, cx: &App) -> bool;
    fn start_voice(&self, events: VoiceEventSender) -> Result<Box<dyn VoiceEngine>>;
}

pub(super) struct Laptop {
    pub monitor: SessionMonitor,
    pub power: PowerManager,
    pub address: Ipv4Addr,
    pub network: PrivateNetwork,
}

impl Environment for Laptop {
    fn session(&mut self) -> Result<SessionStatus> {
        self.monitor.poll()
    }

    fn power(&mut self, working: bool, battery: bool) -> Result<PowerStatus> {
        self.power.update(working, battery)
    }

    fn network_matches(&self) -> bool {
        validate_private_ipv4(self.address).ok() == Some(self.network)
    }

    fn health(&self, cx: &mut App) -> Task<Result<(), Event>> {
        let address = self.address;
        let expected = self.network;
        cx.spawn(async move |cx| {
            let network = cx
                .background_spawn(async move { validate_private_ipv4(address) })
                .await;
            if network.ok() != Some(expected) {
                return Err(Event::Network);
            }
            cx.update(LocalAgentsPage::preflight_personal_server)
                .await
                .map_err(|_| Event::Model)
        })
    }

    fn model_allowed(&self, host: &PersonalHost, thread: &str, cx: &App) -> bool {
        LocalAgentsPage::uses_local_models(host, thread, cx)
    }

    fn start_voice(&self, events: VoiceEventSender) -> Result<Box<dyn VoiceEngine>> {
        let models = VoiceModels::in_data_dir();
        ensure!(
            models.is_installed(),
            "The laptop has no speech models yet. Open a chat on the laptop, click the microphone and download them."
        );
        Ok(Box::new(LocalVoiceEngine::start(
            models,
            LISTENING_SAMPLE_RATE,
            events,
        )?))
    }
}

impl Hosting {
    pub(super) fn check_session(&mut self, journal: &Journal) -> Result<bool> {
        let status = self
            .environment
            .session()
            .inspect_err(|_| self.server.suspend())?;
        if status.invalidated || !status.unlocked || status.resumed {
            if status.resumed {
                self.server.suspend();
                self.resume_on_unlock = true;
                self.notice = Some(
                    "The laptop woke from sleep. Checking the private network and local model."
                        .into(),
                );
                journal.record(Event::Wake, None, None)?;
            } else if status.invalidated || !self.locked {
                self.server.revoke_all();
            }
        }
        self.locked = !status.unlocked;
        Ok(status.unlocked && !status.invalidated && !status.resumed)
    }

    pub(crate) fn projects_unchanged(&self, cx: &App) -> bool {
        self.projects.values().all(|project| {
            project.files.read(cx).check_project(cx).is_ok()
                && (!project.info.rights.notes
                    || second_brain_ui::SecondBrainStore::global(cx)
                        .read(cx)
                        .sharing_notes())
        })
    }

    pub(super) fn pause_changed_project(&mut self, journal: &Journal) -> Result<()> {
        self.server.suspend();
        self.resume_on_unlock = false;
        self.notice = Some("Sharing paused because a project or notebook folder changed. Review the folders and restart sharing.".into());
        journal.record(Event::Project, None, None)
    }

    pub fn allow(&mut self, id: Uuid, journal: &Journal, cx: &App) -> Result<()> {
        if !self.projects_unchanged(cx) {
            self.pause_changed_project(journal)?;
            anyhow::bail!("Review the changed project folders and restart sharing.");
        }
        ensure!(
            self.check_session(journal)?,
            "Unlock the laptop and request a new connection."
        );
        if !self.environment.network_matches() {
            self.server.suspend();
            journal.record(Event::Network, None, None)?;
            anyhow::bail!(
                "The selected private network changed. Check Network and resume sharing."
            );
        }
        self.server.allow(id, true, journal)
    }

    pub(super) fn check_health(&mut self, cx: &mut Context<Controller>) {
        if self.checking || self.last_check.elapsed() < Duration::from_secs(5) {
            return;
        }
        self.checking = true;
        let instance = self.instance;
        let check = self.environment.health(cx);
        cx.spawn(async move |this, cx| {
            let result = check.await;
            this.update(cx, |state, cx| {
                let Some(host) = state
                    .hosting
                    .as_mut()
                    .filter(|host| host.instance == instance)
                else {
                    return;
                };
                host.checking = false;
                host.last_check = Instant::now();
                if let Err(event) = result {
                    host.server.suspend();
                    host.notice = Some(event.detail().1.into());
                    if let Some(journal) = state.journal.as_ref() {
                        journal.record(event, None, None).log_err();
                    }
                    cx.notify();
                }
            })
            .log_err();
        })
        .detach();
    }

    pub fn network_matches(&self) -> bool {
        self.environment.network_matches()
    }

    pub fn replace_environment(
        &mut self,
        monitor: SessionMonitor,
        address: Ipv4Addr,
        network: PrivateNetwork,
    ) {
        self.environment = Box::new(Laptop {
            monitor,
            address,
            network,
            power: PowerManager::default(),
        });
        self.instance = Uuid::new_v4();
        self.resume_on_unlock = false;
        self.locked = false;
        self.notice = None;
        self.checking = false;
        self.last_check = Instant::now();
    }
}
