mod reconcile;
#[cfg(test)]
mod tests;

use std::{
    collections::{BTreeMap, VecDeque},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui::Context;
use personal_network::{
    Action, Answer, Client, ClientEvent, Command, Event, Journal, Progress, Query, Request,
    SharedProject, Update, timestamp,
};
use personal_transport::Identity;
use util::ResultExt as _;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::{CLIENT_KEY, Controller, Mode, identity, machine_name, voice::VoiceLink};

#[derive(Clone, Copy, PartialEq, Eq, Default, PartialOrd, Ord)]
pub(super) enum Tab {
    #[default]
    Threads,
    Files,
    Terminal,
    Notes,
}

#[derive(Default, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Selection {
    pub project: String,
    pub tab: Tab,
    pub item: Option<String>,
}

#[derive(Default, Clone)]
pub(super) struct Draft {
    pub text: String,
    pub version: String,
    pub title: String,
    base: String,
    awaiting_version: bool,
    pub incoming: Option<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Delivery {
    Submitted,
    Checking,
    Missing,
    Unconfirmed,
}

struct Pending {
    delivery: Delivery,
    selection: Selection,
    draft: Draft,
    command: Command,
}

#[derive(Default)]
pub(super) struct Desktop {
    pub connection: Option<Client>,
    pub connected: bool,
    pub hostname: String,
    pub device_id: String,
    pub session: Option<Uuid>,
    server: String,
    pub last_seen: Option<u64>,
    pub projects: Vec<SharedProject>,
    pub selection: Selection,
    pub entries: Vec<(String, String)>,
    pub drafts: BTreeMap<Selection, Draft>,
    history: BTreeMap<String, BTreeMap<Uuid, Update>>,
    selected_result: BTreeMap<String, Uuid>,
    accepted: BTreeMap<Uuid, Pending>,
    pub thread: Option<Progress>,
    thread_revision: Option<Uuid>,
    pub answer: Answer,
    /// Tells an answer that is still empty from one that was not read yet.
    pub has_answer: bool,
    pub note: Option<String>,
    pub error: Option<String>,
    pub status: String,
    pub generation: u64,
    temporary: Option<Identity>,
    pub search: String,
    pending: Option<Pending>,
    sequence: BTreeMap<String, u64>,
    pending_requests: VecDeque<Request>,
    last_poll: Option<Instant>,
    polling_changes: bool,
    reading: bool,
    pub voice: Option<VoiceLink>,
}

impl Controller {
    pub(super) fn connect(&mut self, password: Zeroizing<String>, cx: &mut Context<Self>) {
        if self.busy
            || self.backups.running
            || self.hosting.is_some()
            || self.preferences.mode != Mode::Client
            || self.desktop.connection.is_some()
        {
            return;
        }
        if let Err(error) = self.journal() {
            return self.fail(error, cx);
        }
        let preferences = self.preferences.clone();
        let server = preferences.pin.trim().to_ascii_lowercase();
        if !self.desktop.server.is_empty() && self.desktop.server != server {
            return self.fail(
                "Switch to Standalone before pairing a different laptop.",
                cx,
            );
        }
        if self.desktop.server.is_empty()
            && let Some(previous) = self.offline.remove(&server)
        {
            self.desktop = previous;
            self.desktop.generation += 1;
        }
        let temporary = self.desktop.temporary.clone();
        let previous_device = self.desktop.device_id.clone();
        let unfinished = self.desktop.waiting() || !self.desktop.accepted.is_empty();
        self.start_generation += 1;
        let generation = self.start_generation;
        self.error = None;
        self.busy = true;
        self.desktop.status = "Verifying the laptop…".into();
        self.desktop.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = async {
                let address = preferences
                    .address
                    .trim()
                    .parse()
                    .context("Enter the private laptop address and port.")?;
                let pin = server;
                ensure!(
                    pin.len() == 64 && pin.bytes().all(|byte| byte.is_ascii_hexdigit()),
                    "Copy the full server fingerprint from the laptop."
                );
                let identity = if preferences.remember {
                    identity(CLIENT_KEY, cx).await?.0
                } else if let Some(temporary) = temporary {
                    temporary
                } else {
                    Identity::generate()?
                };
                let id = identity.device_id();
                ensure!(!unfinished || id == previous_device, "Reconnect with the original Remember device setting to check outstanding commands.");
                let temporary = (!preferences.remember).then(|| identity.clone());
                let client = Client::connect(address, pin, identity, password, machine_name())?;
                Ok::<_, anyhow::Error>((client, id, temporary))
            }
            .await;
            this.update(cx, |state, cx| {
                state.busy = false;
                match result {
                    Ok((client, id, temporary)) if state.preferences.mode == Mode::Client && generation == state.start_generation => {
                        if state.desktop.device_id != id {
                            state.desktop.sequence.clear();
                            state.desktop.history.clear();
                            state.desktop.selected_result.clear();
                        }
                        if temporary.is_some() {
                            state.desktop.temporary = temporary;
                        }
                        state.desktop.device_id = id;
                        state.desktop.connection = Some(client);
                        state.save(cx);
                        state.schedule(cx);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        state.desktop.status = "Disconnected".into();
                        state.fail(error, cx);
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}

impl Controller {
    pub(super) fn park_desktop(&mut self) {
        let desktop = std::mem::take(&mut self.desktop);
        if !desktop.server.is_empty() {
            self.offline.insert(desktop.server.clone(), desktop);
        }
    }
}

impl Desktop {
    pub fn disconnect(&mut self, journal: Option<&Journal>) -> Result<()> {
        self.connection = None;
        self.connected = false;
        self.status = "Disconnected".into();
        self.pending_requests.clear();
        self.last_poll = None;
        self.polling_changes = false;
        self.reading = false;
        if let Some(voice) = self.voice.take() {
            voice.fail("The connection to the laptop ended.");
        }
        if let Some(id) = self.session.take()
            && let Some(journal) = journal
        {
            journal.record(Event::Disconnected, Some(&self.server), Some(id))?;
        }
        Ok(())
    }

    pub fn select(&mut self, selection: Selection) {
        self.selection = selection;
        self.entries.clear();
        self.thread = None;
        self.thread_revision = None;
        self.answer = Answer::default();
        self.has_answer = false;
        self.note = None;
        self.search.clear();
        self.last_poll = None;
        self.generation += 1;
        self.refresh();
    }

    pub fn refresh(&mut self) {
        if !self.connected || self.selection.project.is_empty() {
            return;
        }
        let query = match (self.selection.tab, self.selection.item.clone()) {
            (Tab::Threads, None) => Query::Threads,
            (Tab::Threads, Some(id)) => Query::Thread {
                id,
                known_version: self.thread_revision,
            },
            (Tab::Files, None) => Query::Files {
                search: self.search.clone(),
            },
            (Tab::Files, Some(path)) => Query::Document {
                path,
                known_version: self
                    .drafts
                    .get(&self.selection)
                    .and_then(Draft::known_version),
            },
            (Tab::Notes, None) => Query::Notes {
                search: self.search.clone(),
            },
            (Tab::Notes, Some(id)) => Query::Note { id },
            (Tab::Terminal, _) => return,
        };
        self.pending_requests
            .retain(|request| !matches!(request, Request::Read { .. }));
        self.pending_requests.push_back(Request::Read {
            project: self.selection.project.clone(),
            query,
        });
    }

    pub fn add_to_draft(&mut self, selection: &Selection, text: &str) {
        if text.is_empty() {
            return;
        }
        let draft = &mut self.drafts.entry(selection.clone()).or_default().text;
        if !draft.is_empty() && !draft.ends_with(char::is_whitespace) {
            draft.push(' ');
        }
        draft.push_str(text);
        if *selection == self.selection {
            self.generation += 1;
        }
    }

    pub fn draft(&self) -> Draft {
        self.drafts
            .get(&self.selection)
            .cloned()
            .unwrap_or_default()
    }

    pub fn waiting(&self) -> bool {
        self.pending.is_some()
    }

    pub fn executing_selection(&self) -> bool {
        self.pending
            .iter()
            .chain(self.accepted.values())
            .any(|entry| entry.selection == self.selection)
    }

    pub fn awaiting_file_version(&self) -> bool {
        self.drafts
            .get(&self.selection)
            .is_some_and(|draft| draft.awaiting_version)
    }

    pub fn submit(&mut self, action: Action, draft: Draft) -> Result<()> {
        ensure!(
            self.connected && !self.checking(),
            "Reconnect and check the previous command first."
        );
        ensure!(
            self.pending.is_none(),
            "A command still needs confirmation from the laptop."
        );
        ensure!(
            !self.executing_selection() || matches!(action, Action::Decision { .. }),
            "The previous command is still in progress."
        );
        if matches!(action, Action::Edit { .. }) {
            ensure!(
                !self.awaiting_file_version() && draft.incoming.is_none(),
                "Read the latest file version before saving again."
            );
        }
        let command = Command {
            id: Uuid::new_v4(),
            project: self.selection.project.clone(),
            action,
        };
        self.connection
            .as_ref()
            .context("Disconnected")?
            .send(Request::Submit(command.clone()))?;
        self.pending = Some(Pending {
            delivery: Delivery::Submitted,
            selection: self.selection.clone(),
            draft,
            command,
        });
        self.error = None;
        Ok(())
    }

    pub fn pending_id(&self) -> Option<Uuid> {
        self.pending.as_ref().map(|pending| pending.command.id)
    }

    fn checking(&self) -> bool {
        self.pending
            .as_ref()
            .is_some_and(|pending| pending.delivery == Delivery::Checking)
    }

    pub fn can_retry(&self) -> bool {
        self.connected
            && self
                .pending
                .as_ref()
                .is_some_and(|pending| pending.delivery == Delivery::Missing)
    }

    pub fn retry(&mut self, id: Uuid) -> Result<()> {
        ensure!(
            self.can_retry() && self.pending_id() == Some(id),
            "Wait for the laptop to check the original command."
        );
        let pending = self.pending.as_mut().context("No command to retry")?;
        self.connection
            .as_ref()
            .context("Disconnected")?
            .send(Request::Submit(pending.command.clone()))?;
        pending.delivery = Delivery::Submitted;
        self.error = None;
        Ok(())
    }

    pub fn can_abandon(&self) -> bool {
        self.connected
            && self.pending.as_ref().is_some_and(|pending| {
                matches!(pending.delivery, Delivery::Missing | Delivery::Unconfirmed)
            })
    }

    pub fn abandon(&mut self, id: Uuid) {
        if self.can_abandon() && self.pending_id() == Some(id) {
            self.error = None;
            self.pending = None;
        }
    }

    pub fn tick(&mut self, journal: &Journal, cx: &mut Context<Controller>) -> Result<()> {
        while let Some(event) = self.connection.as_ref().and_then(Client::poll) {
            cx.notify();
            match event {
                ClientEvent::Waiting { id, server } => {
                    if !self.server.is_empty() && self.server != server {
                        self.connection = None;
                        self.status = "Disconnected".into();
                        anyhow::bail!(
                            "The server identity changed. Return to Standalone before pairing a different laptop."
                        );
                    }
                    self.server = server;
                    self.session = Some(id);
                    self.status = "Waiting for approval on the laptop".into();
                    journal.record(Event::Requested, Some(&self.server), Some(id))?;
                }
                ClientEvent::Connected { hostname, projects } => {
                    self.connected = true;
                    self.last_seen = Some(timestamp());
                    self.hostname = hostname
                        .chars()
                        .filter(|c| c.is_alphanumeric() || " ._-".contains(*c))
                        .take(63)
                        .collect();
                    self.status = "Connected".into();
                    self.error = None;
                    journal.record(Event::Connected, Some(&self.server), self.session)?;
                    self.synchronize(projects);
                }
                ClientEvent::Received(request, response) => {
                    self.last_seen = Some(timestamp());
                    self.received(request, response);
                }
                ClientEvent::Closed(message) => {
                    let event = if self.connected {
                        Event::Network
                    } else if message.is::<personal_transport::ProtocolMismatch>() {
                        Event::Protocol
                    } else {
                        Event::Authentication
                    };
                    let recorded = journal.record(
                        event,
                        (!self.server.is_empty()).then_some(self.server.as_str()),
                        self.session,
                    );
                    self.error = Some(message.to_string());
                    self.disconnect(Some(journal))?;
                    recorded?;
                    return Ok(());
                }
            }
        }
        if !self.connected {
            return Ok(());
        }
        if let Some(voice) = &mut self.voice
            && let Some(connection) = &self.connection
            && !voice.step(connection)
        {
            self.voice = None;
        }
        if self.pending_requests.is_empty()
            && !self.checking()
            && !self.polling_changes
            && !self.reading
            && !self.selection.project.is_empty()
            && self
                .last_poll
                .is_none_or(|last| last.elapsed() >= Duration::from_secs(1))
        {
            self.last_poll = Some(Instant::now());
            let project = self.selection.project.clone();
            let after = self.sequence.get(&project).copied().unwrap_or_default();
            self.pending_requests
                .push_back(Request::Changes { project, after });
            if self.selection.item.is_some()
                && self.selection.tab != Tab::Terminal
                && !(self.selection.tab == Tab::Files && self.executing_selection())
            {
                self.refresh();
            }
        }
        if let Some(request) = self.pending_requests.front()
            && (!self.checking() || matches!(request, Request::Status { .. }))
            && (!self.reading || !matches!(request, Request::Read { .. }))
            && let Some(connection) = &self.connection
        {
            connection.send(request.clone())?;
            match request {
                Request::Changes { .. } => self.polling_changes = true,
                Request::Read { .. } => self.reading = true,
                _ => {}
            }
            self.pending_requests.pop_front();
        }
        Ok(())
    }
}
