mod backup;
pub mod coordinator;
mod desktop;
mod host;
mod lifecycle;
mod views;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Global, Task};
use personal_network::{Journal, Rights};
use personal_transport::Identity;
use project::Project;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use workspace::{AppState, shutdown};
use zeroize::Zeroizing;

use crate::{backup::Backups, desktop::Desktop, host::Hosting};
pub use views::{remote_projects, settings, title_button};

pub const SETTINGS_PATH: &str = "personal_network";
const HOST_KEY: &str = "zed-personal://host-identity";
const CLIENT_KEY: &str = "zed-personal://device-identity";
const PASSWORD_KEY: &str = "zed-personal://server-verifier";
const BACKUP_KEY: &str = "zed-personal://recovery";

#[derive(Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
enum Mode {
    #[default]
    Standalone,
    Server,
    Client,
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(default)]
struct Preferences {
    mode: Mode,
    address: String,
    pin: String,
    remember: bool,
    auto_start: bool,
    battery: bool,
    shares: BTreeMap<String, Rights>,
    git_directories: BTreeMap<PathBuf, PathBuf>,
    backup_projects: BTreeSet<String>,
    comparison_names: BTreeMap<PathBuf, String>,
    backup: PathBuf,
    pause_hourly_backups: bool,
    checkpoint_before_share: bool,
    second_destination: PathBuf,
    log_days: Option<u32>,
    log_megabytes: Option<u32>,
}

fn machine_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "Unknown device".into())
}

impl Preferences {
    fn read(directory: &Path) -> Result<Self> {
        match fs::read(directory.join("preferences.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self, directory: &Path) -> Result<()> {
        fs::create_dir_all(directory)?;
        let mut file = tempfile::NamedTempFile::new_in(directory)?;
        serde_json::to_writer_pretty(&mut file, self)?;
        file.as_file().sync_all()?;
        file.persist(directory.join("preferences.json"))?;
        Ok(())
    }
}

struct Network(Entity<Controller>);
impl Global for Network {}

struct Controller {
    directory: PathBuf,
    preferences: Preferences,
    journal: Option<Journal>,
    hosting: Option<Hosting>,
    desktop: Desktop,
    offline: BTreeMap<String, Desktop>,
    backups: Backups,
    busy: bool,
    error: Option<String>,
    timer: Option<Task<()>>,
    start_generation: u64,
}

pub fn observe_client_mode<T: 'static>(cx: &mut Context<T>) {
    let Some(state) = cx.try_global::<Network>().map(|network| network.0.clone()) else {
        return;
    };
    let mut showing = state.read(cx).preferences.mode == Mode::Client;
    cx.observe(&state, move |_, state, cx| {
        let client = state.read(cx).preferences.mode == Mode::Client;
        if showing != client {
            showing = client;
            cx.notify();
        }
    })
    .detach();
}

pub fn init(cx: &mut App) {
    install(paths::data_dir().join("personal_network"), cx);
}

#[cfg(feature = "test-support")]
pub fn init_test(directory: PathBuf, cx: &mut App) {
    install(directory, cx);
}

fn install(directory: PathBuf, cx: &mut App) {
    if cx.has_global::<Network>() {
        return;
    }
    let mut error = None;
    let preferences = Preferences::read(&directory).unwrap_or_else(|problem| {
        error = Some(format!("Network settings could not be read. {problem}"));
        Preferences::default()
    });
    let auto_start = preferences.auto_start && preferences.mode == Mode::Server;
    if preferences.mode == Mode::Server {
        second_brain_ui::SecondBrainStore::global(cx)
            .update(cx, |store, cx| store.set_server_mode(true, cx));
    }
    let controller = cx.new(|_| Controller {
        directory,
        preferences,
        error,
        journal: None,
        hosting: None,
        desktop: Desktop::default(),
        offline: BTreeMap::new(),
        backups: Backups::default(),
        busy: false,
        timer: None,
        start_generation: 0,
    });
    cx.set_global(Network(controller.clone()));
    controller.update(cx, |state, cx| state.update_backup_timer(cx));
    personal_orchestrator_host::Host::install(
        controller.read(cx).directory.join("orchestrator"),
        cx,
    );
    coordinator::watch_workspaces(cx);
    shutdown::install_async(
        |reason, cx| {
            let state = Controller::global(cx);
            let mut active = state
                .read(cx)
                .hosting
                .as_ref()
                .map(|host| host.active(reason, cx))
                .unwrap_or_default();
            active.extend(personal_orchestrator_host::Host::active(cx));
            active
        },
        |reason, approved, cx| {
            Controller::global(cx).update(cx, |state, cx| {
                state.stop_if_unchanged(reason, approved, cx)
            })
        },
        cx,
    );
    if auto_start {
        cx.spawn(async move |cx| {
            for _ in 0..60 {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let done = controller.update(cx, |state, cx| {
                    if !state.preferences.auto_start
                        || state.preferences.mode != Mode::Server
                        || state.busy
                        || state.hosting.is_some()
                        || state.start_generation > 0
                    {
                        return true;
                    }
                    let projects = open_projects(cx);
                    if !state
                        .preferences
                        .shares
                        .keys()
                        .all(|id| projects.contains_key(id))
                    {
                        return false;
                    }
                    state.start(Zeroizing::new(String::new()), cx);
                    true
                });
                if done {
                    return;
                }
            }
            controller.update(cx, |state, cx| {
                state.fail(
                    "Open the selected projects on the laptop, then start the server.",
                    cx,
                )
            });
        })
        .detach();
    }
}

struct LocalProject {
    entity: Entity<Project>,
    name: String,
    roots: Vec<PathBuf>,
}

fn open_projects(cx: &App) -> BTreeMap<String, LocalProject> {
    let Some(app) = AppState::try_global(cx) else {
        return BTreeMap::new();
    };
    let mut projects = BTreeMap::new();
    for workspace in app
        .workspace_store
        .read(cx)
        .workspaces()
        .filter_map(|workspace| workspace.upgrade())
    {
        let project = workspace.read(cx).project();
        let state = project.read(cx);
        if !state.is_local() || state.is_disconnected(cx) {
            continue;
        }
        let roots = state.worktree_paths(cx).folder_path_list().paths().to_vec();
        if roots.is_empty() || roots.iter().any(|root| root.to_str().is_none()) {
            continue;
        }
        let mut digest = Sha256::new();
        for path in &roots {
            digest.update(path.as_os_str().as_encoded_bytes());
            digest.update([0]);
        }
        let id = hex::encode(digest.finalize());
        let name = roots
            .iter()
            .filter_map(|path| path.file_name())
            .map(|name| name.to_string_lossy())
            .collect::<Vec<_>>()
            .join(", ");
        projects.entry(id).or_insert_with(|| LocalProject {
            entity: project.clone(),
            name,
            roots,
        });
    }
    projects
}

fn credential_target(key: &str, directory: &Path) -> String {
    // Separate --user-data-dir profiles must not share a device key, password or recovery code.
    let profile = Sha256::digest(directory.as_os_str().as_encoded_bytes());
    format!("{key}/{}", hex::encode(profile))
}

async fn read_secret(key: &str, cx: &AsyncApp) -> Result<Option<Zeroizing<Vec<u8>>>> {
    let target = cx.update(|cx| credential_target(key, &Controller::global(cx).read(cx).directory));
    Ok(zed_credentials_provider::system_keychain()
        .read_credentials(&target, cx)
        .await?
        .map(|(_, value)| Zeroizing::new(value)))
}

async fn write_secret(key: &str, value: Zeroizing<Vec<u8>>, cx: &AsyncApp) -> Result<()> {
    let target = cx.update(|cx| credential_target(key, &Controller::global(cx).read(cx).directory));
    zed_credentials_provider::system_keychain()
        .write_credentials(&target, "Zed-Personal", &value, cx)
        .await
}

async fn identity(key: &str, cx: &AsyncApp) -> Result<(Identity, bool)> {
    if let Some(bytes) = read_secret(key, cx).await? {
        return Ok((Identity::from_secret(&bytes)?, false));
    }
    let identity = Identity::generate()?;
    write_secret(key, Zeroizing::new(identity.secret_bytes()), cx).await?;
    Ok((identity, true))
}

impl Controller {
    fn global(cx: &App) -> Entity<Self> {
        cx.global::<Network>().0.clone()
    }

    fn fail(&mut self, message: impl ToString, cx: &mut Context<Self>) {
        self.error = Some(message.to_string());
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.preferences.save(&self.directory) {
            self.fail(error, cx);
        } else {
            self.update_backup_timer(cx);
        }
        cx.notify();
    }

    fn journal(&mut self) -> Result<&mut Journal> {
        if self.journal.is_none() {
            let mut journal = Journal::open(&self.directory)?;
            journal.days = self.preferences.log_days.unwrap_or(14).clamp(1, 365);
            journal.max_bytes =
                u64::from(self.preferences.log_megabytes.unwrap_or(50).clamp(1, 512)) * 1024 * 1024;
            self.journal = Some(journal);
        }
        self.journal
            .as_mut()
            .context("Open the connection log again")
    }

    fn schedule(&mut self, cx: &mut Context<Self>) {
        if self.timer.is_some() {
            return;
        }
        self.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
                if !this
                    .update(cx, |state, cx| {
                        if state.hosting.is_none() && state.desktop.connection.is_none() {
                            state.timer = None;
                            return false;
                        }
                        if let Err(error) = state.tick(cx) {
                            state.fail(error, cx);
                        }
                        true
                    })
                    .unwrap_or(false)
                {
                    break;
                }
            }
        }));
    }

    fn tick(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let journal = self
            .journal
            .as_ref()
            .context("Connection log unavailable")?;
        if let Some(host) = self.hosting.as_mut() {
            host.tick(journal, self.preferences.battery, cx)?;
            if host.resume_on_unlock && !host.locked && !self.busy {
                self.resume(true, cx);
            }
        } else {
            self.desktop.tick(journal, cx)?;
        }
        Ok(())
    }
}
