//! Keeps the look and the editor preferences the same on all PCs of one person,
//! through the private Git repository of the Second Brain.

mod filter;
mod page;
mod preferences;
mod snapshot;
#[cfg(test)]
mod tests;

use std::{
    fs,
    io::ErrorKind,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, Context, Entity, Global, Subscription, Task, prelude::*};
use second_brain::{GitSyncConfig, SyncState};
use second_brain_ui::{SecondBrainStore, StoreEvent};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use settings::SettingsStore;

use crate::{
    preferences::{Change, LocalFiles},
    snapshot::Snapshot,
};

pub use page::page;

pub const SETTINGS_PATH: &str = "settings_sync";

pub fn init(cx: &mut App) {
    let files = LocalFiles {
        settings: paths::settings_file().clone(),
        keymap: paths::keymap_file().clone(),
        themes: paths::themes_dir().clone(),
        snippets: paths::snippets_dir().clone(),
    };
    let state_dir = paths::data_dir().join("settings_sync");
    let sync = cx.new(|cx| SettingsSync::new(files, state_dir, cx));
    cx.set_global(GlobalSettingsSync(sync));
}

struct GlobalSettingsSync(Entity<SettingsSync>);

impl Global for GlobalSettingsSync {}

/// What this PC remembers between two starts.
#[derive(Clone, Default, Serialize, Deserialize)]
struct SavedState {
    enabled: bool,
    /// The notes folder that `base` came from.
    folder: PathBuf,
    /// The shared preferences as this PC last took or sent them. Whatever is
    /// different here now was changed on this PC.
    base: Value,
}

impl SavedState {
    fn read(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn write(&self, path: &Path) -> Result<()> {
        second_brain::storage::atomic_write_file(path, &serde_json::to_vec_pretty(self)?)?;
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Action {
    /// Only looks what is different.
    Look,
    /// Takes what other PCs shared, except what was changed on this PC.
    Receive,
    /// The same, and then sends the result to the other PCs.
    Share,
    /// Takes everything that was shared, also over changes on this PC.
    UseShared,
}

#[derive(Clone, Default)]
struct Overview {
    shared_by: Option<(String, String)>,
    /// Preferences on this PC that are not shared, or have another value.
    different: Vec<String>,
    skipped: Vec<String>,
}

struct Plan {
    changes: Vec<Change>,
    state: SavedState,
    overview: Overview,
}

fn describe(path: &[String]) -> String {
    match path {
        [kind, path @ ..] if kind == "settings" => path.join("."),
        [kind, _, _, keystrokes] if kind == "keymap" => format!("Shortcut {keystrokes}"),
        [kind, name] if kind == "themes" => format!("Theme {name}"),
        [kind, name] if kind == "snippets" => format!("Snippets {name}"),
        path => path.join("."),
    }
}

/// Works out the changes for this PC. When sharing, also writes the file for the others.
fn plan(
    files: &LocalFiles,
    repository: &Path,
    device: &str,
    state: SavedState,
    action: Action,
) -> Result<Plan> {
    let local = files.read()?;
    let newest = Snapshot::newest(repository)?;
    let empty = json!({});
    let base = if state.folder == repository {
        &state.base
    } else {
        &empty
    };
    let shared = newest
        .as_ref()
        .map_or(&empty, |snapshot| &snapshot.preferences);

    let (result, base) = match action {
        Action::Look => (local.value.clone(), state.base.clone()),
        // Without anything shared there is nothing to follow, and nothing to remove.
        Action::Receive if newest.is_none() => (local.value.clone(), state.base.clone()),
        Action::Receive => (
            preferences::merge(base, &local.value, shared),
            shared.clone(),
        ),
        Action::UseShared => {
            ensure!(newest.is_some(), "No PC has shared its settings yet");
            (preferences::overlay(&local.value, shared), shared.clone())
        }
        Action::Share => {
            let result = if newest.is_some() {
                preferences::merge(base, &local.value, shared)
            } else {
                local.value.clone()
            };
            if newest.is_none() || !preferences::changes(shared, &result).is_empty() {
                Snapshot::publish(repository, device, &result, newest.as_ref())?;
            }
            (result.clone(), result)
        }
    };

    let now_shared = if action == Action::Share {
        Snapshot::newest(repository)?
    } else {
        newest
    };
    let different = match &now_shared {
        Some(snapshot) => preferences::changes(&snapshot.preferences, &result)
            .iter()
            .map(|(path, _)| describe(path))
            .collect(),
        None => Vec::new(),
    };
    Ok(Plan {
        changes: preferences::changes(&local.value, &result),
        state: SavedState {
            enabled: state.enabled || matches!(action, Action::Share | Action::UseShared),
            folder: repository.to_path_buf(),
            base,
        },
        overview: Overview {
            shared_by: now_shared.map(|snapshot| (snapshot.device, snapshot.shared_at)),
            different,
            skipped: local.skipped,
        },
    })
}

struct SettingsSync {
    files: LocalFiles,
    state_dir: PathBuf,
    state: SavedState,
    overview: Option<Overview>,
    has_repository: bool,
    error: Option<String>,
    /// Runs one at a time, because each one reads what the one before wrote.
    task: Option<Task<()>>,
    pending: Option<Action>,
    _subscription: Subscription,
}

impl SettingsSync {
    fn new(files: LocalFiles, state_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let store = SecondBrainStore::global(cx);
        let subscription = cx.subscribe(&store, |this: &mut Self, store, event, cx| match event {
            StoreEvent::FolderChanged => {
                this.overview = None;
                this.has_repository = false;
                this.run(Action::Look, cx);
            }
            StoreEvent::SyncStatusChanged => {
                let is_syncing = store
                    .read(cx)
                    .sync_status()
                    .is_none_or(|status| status.state == SyncState::Syncing);
                if this.follows_folder(cx) && !is_syncing {
                    this.run(Action::Receive, cx);
                }
                cx.notify();
            }
            StoreEvent::NotesChanged
            | StoreEvent::OtherPcChanged
            | StoreEvent::AgentWrote(_)
            | StoreEvent::AgentWriteResolved(_) => {}
        });
        let (state, error) = match SavedState::read(&state_dir.join("state.json")) {
            Ok(state) => (state, None),
            Err(error) => (
                SavedState::default(),
                Some(format!(
                    "Settings sync is off, its state is unreadable: {error:#}"
                )),
            ),
        };
        let this = Self {
            files,
            state_dir,
            state,
            overview: None,
            has_repository: false,
            error,
            task: None,
            pending: None,
            _subscription: subscription,
        };
        if this.follows_folder(cx) {
            // Opening the folder starts its Git sync, which reports back above. That
            // waits for the rest of the startup, which can still pause the sync.
            cx.spawn(async move |_, cx| {
                let opened = store.update(cx, |store, cx| store.open(cx));
                if let Err(error) = opened.await {
                    log::error!("Could not open the notes folder for settings sync: {error:#}");
                }
            })
            .detach();
        }
        this
    }

    /// Another notes folder can belong to someone else, so it needs a new choice.
    fn follows_folder(&self, cx: &App) -> bool {
        self.state.enabled
            && SecondBrainStore::global(cx).read(cx).folder() == Some(self.state.folder.as_path())
    }

    fn turn_off(&mut self, cx: &mut Context<Self>) {
        self.state.enabled = false;
        self.pending = None;
        self.save_state();
        cx.notify();
    }

    fn save_state(&mut self) {
        if let Err(error) = self.state.write(&self.state_dir.join("state.json")) {
            self.error = Some(format!("{error:#}"));
        }
    }

    fn run(&mut self, action: Action, cx: &mut Context<Self>) {
        if self.task.is_some() {
            // A click matters more than looking again.
            if !matches!(self.pending, Some(Action::Share | Action::UseShared)) {
                self.pending = Some(action);
            }
            return;
        }
        let store = SecondBrainStore::global(cx);
        if store.read(cx).folder().is_none() {
            return;
        }
        let device = GitSyncConfig::default().device_name;
        let files = self.files.clone();
        let mut state = self.state.clone();
        state.enabled = self.follows_folder(cx);
        let backup = self.state_dir.join("before-using-shared");
        let work = store.update(cx, |store, cx| {
            store.run(cx, move |opened| {
                if opened.git_sync().is_none() {
                    return Ok(None);
                }
                let repository = opened.brain.root_dir();
                let plan = plan(&files, repository, &device, state, action)?;
                if action == Action::UseShared {
                    files.back_up(&plan.changes, &backup)?;
                }
                files.write(&plan.changes)?;
                if action == Action::Share
                    && let Some(sync) = opened.git_sync()
                {
                    sync.notify_local_change();
                }
                Ok(Some(plan))
            })
        });
        self.task = Some(cx.spawn(async move |this, cx| {
            let result = async {
                let Some(plan) = work.await? else {
                    return anyhow::Ok(None);
                };
                let changes = plan.changes.clone();
                if changes.iter().any(|(path, _)| path[0] == "settings") {
                    let written = cx.update(|cx| {
                        let fs = <dyn ::fs::Fs>::global(cx);
                        cx.global::<SettingsStore>()
                            .update_settings_text(fs, move |text| {
                                Ok(preferences::edit_settings(text, &changes))
                            })
                    });
                    written.await.context("Zed is closing")??;
                }
                Ok(Some(plan))
            }
            .await;
            this.update(cx, |this, cx| {
                this.finish(action, result, cx);
            })
            .ok();
        }));
        cx.notify();
    }

    fn finish(&mut self, action: Action, result: Result<Option<Plan>>, cx: &mut Context<Self>) {
        self.task = None;
        match result {
            Ok(plan) => {
                self.error = None;
                self.has_repository = plan.is_some();
                if let Some(plan) = plan {
                    self.overview = Some(plan.overview);
                    // Turning the sync off while it ran wins.
                    let turned_off = action == Action::Receive && !self.state.enabled;
                    if action != Action::Look && !turned_off {
                        self.state = plan.state;
                        self.save_state();
                    }
                }
            }
            Err(error) => self.error = Some(format!("{error:#}")),
        }
        if let Some(action) = self.pending.take() {
            self.run(action, cx);
        }
        cx.notify();
    }
}
