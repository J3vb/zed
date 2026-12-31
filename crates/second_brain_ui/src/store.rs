use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow};
use db::kvp::KeyValueStore;
use futures::{
    FutureExt as _, StreamExt as _,
    channel::mpsc::{UnboundedSender, unbounded},
    future::Shared,
};
use gpui::{App, Context, Entity, EventEmitter, Global, Task, prelude::*};
use parking_lot::Mutex;
use second_brain::{
    AgentWrite, AgentWrites, GitSyncConfig, GitSyncCoordinator, NoteWatcher, SecondBrain,
    SecondBrainConfig, SyncStatus, agent_writes_path,
    note_sync::{NoteSync, Pc},
    start_git_sync,
};
use util::ResultExt as _;

use crate::{
    agent_link::{self, AgentServer},
    note_editor::Draft,
    pc_notes::{self, PcNotes},
};

const FOLDER_KEY: &str = "second_brain_folder";
const ASK_FIRST_KEY: &str = "second_brain_ask_first";

pub enum StoreEvent {
    FolderChanged,
    NotesChanged,
    AgentWrote(AgentWrite),
    AgentWriteResolved(String),
    SyncStatusChanged,
    /// The notes on the other PC, or the connection with it.
    OtherPcChanged,
}

enum BackgroundEvent {
    NotesChanged,
    AgentWrote(AgentWrite),
    SyncStatusChanged(SyncStatus),
}

struct VersionedBackgroundEvent {
    generation: u64,
    event: BackgroundEvent,
}

/// The opened notes folder, with its search index.
pub struct OpenedBrain {
    pub brain: Arc<SecondBrain>,
    pub agent_writes: Arc<AgentWrites>,
    pub note_sync: NoteSync,
    git_sync: Mutex<Option<Arc<GitSyncCoordinator>>>,
    _watcher: Option<NoteWatcher>,
}

impl OpenedBrain {
    pub fn git_sync(&self) -> Option<Arc<GitSyncCoordinator>> {
        self.git_sync.lock().clone()
    }

    pub(crate) fn stop_git_sync(&self) {
        let git_sync = self.git_sync.lock().take();
        drop(git_sync);
    }
}

type SharedTask<T> = Shared<Task<Result<Arc<T>, Arc<anyhow::Error>>>>;

pub struct SecondBrainStore {
    /// Holds the index and the list of agent writes, which stay on this PC.
    state_dir: PathBuf,
    folder: Option<PathBuf>,
    ask_first: bool,
    /// Loaded when first needed, to use no memory before that.
    opened: Option<SharedTask<OpenedBrain>>,
    server: Option<SharedTask<AgentServer>>,
    sync_status: Option<SyncStatus>,
    pub(crate) generation: u64,
    pub(crate) pc_notes: PcNotes,
    events_tx: UnboundedSender<VersionedBackgroundEvent>,
    /// Text that was not saved yet, kept while another page is shown.
    pub(crate) draft: Option<Draft>,
    /// Shown first the next time that the page opens.
    pub(crate) note_to_show: Option<String>,
    _receive_events: Task<()>,
}

struct GlobalSecondBrainStore(Entity<SecondBrainStore>);

impl Global for GlobalSecondBrainStore {}

impl EventEmitter<StoreEvent> for SecondBrainStore {}

impl SecondBrainStore {
    pub fn init_global(state_dir: PathBuf, cx: &mut App) {
        let store = cx.new(|cx| Self::new(state_dir, cx));
        cx.set_global(GlobalSecondBrainStore(store.clone()));
        if store.read(cx).folder.is_some() {
            agent_link::register(&store, cx);
        }
        pc_notes::init(&store, cx);
    }

    pub fn global(cx: &App) -> Entity<Self> {
        cx.global::<GlobalSecondBrainStore>().0.clone()
    }

    fn new(state_dir: PathBuf, cx: &mut Context<Self>) -> Self {
        let key_value_store = KeyValueStore::global(cx);
        let read = |key| key_value_store.read_kvp(key).log_err().flatten();
        let (events_tx, mut events_rx) = unbounded();
        Self {
            state_dir,
            folder: read(FOLDER_KEY).map(PathBuf::from),
            ask_first: read(ASK_FIRST_KEY).is_some_and(|value| value == "true"),
            opened: None,
            server: None,
            sync_status: None,
            generation: 0,
            pc_notes: PcNotes::default(),
            events_tx,
            draft: None,
            note_to_show: None,
            _receive_events: cx.spawn(async move |this, cx| {
                while let Some(versioned) = events_rx.next().await {
                    let result = this.update(cx, |this, cx| {
                        if versioned.generation != this.generation {
                            return;
                        }
                        match versioned.event {
                            BackgroundEvent::NotesChanged => {
                                cx.emit(StoreEvent::NotesChanged);
                                this.notes_changed(cx);
                            }
                            BackgroundEvent::AgentWrote(write) => {
                                cx.emit(StoreEvent::AgentWrote(write))
                            }
                            BackgroundEvent::SyncStatusChanged(_) if this.syncs_between_pcs() => {}
                            BackgroundEvent::SyncStatusChanged(status) => {
                                this.sync_status = Some(status);
                                cx.emit(StoreEvent::SyncStatusChanged);
                                cx.notify();
                            }
                        }
                    });
                    if result.is_err() {
                        break;
                    }
                }
            }),
        }
    }

    pub fn folder(&self) -> Option<&Path> {
        self.folder.as_deref()
    }

    pub fn sync_status(&self) -> Option<&SyncStatus> {
        self.sync_status.as_ref()
    }

    pub fn sync_now(&mut self, cx: &mut Context<Self>) -> Task<Result<SyncStatus>> {
        let work = self.run(cx, |opened| {
            let sync = opened
                .git_sync()
                .context("git sync is not enabled for this folder")?;
            Ok(sync.sync_now()?)
        });
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                if let Ok(status) = &result {
                    this.sync_status = Some(status.clone());
                    cx.emit(StoreEvent::SyncStatusChanged);
                    cx.emit(StoreEvent::NotesChanged);
                    cx.notify();
                }
            })
            .ok();
            result
        })
    }

    pub(crate) fn forget_git_status(&mut self, cx: &mut Context<Self>) {
        self.sync_status = None;
        cx.emit(StoreEvent::SyncStatusChanged);
    }

    pub fn ask_first(&self) -> bool {
        self.ask_first
    }

    pub fn set_ask_first(&mut self, ask_first: bool, cx: &mut Context<Self>) {
        self.ask_first = ask_first;
        if let Some(opened) = self.opened.clone() {
            if let Some(Ok(opened)) = opened.peek() {
                opened.agent_writes.set_ask_first(ask_first);
            } else {
                cx.spawn(async move |this, cx| {
                    if let Ok(opened) = opened.await {
                        this.read_with(cx, |this, _| {
                            opened.agent_writes.set_ask_first(this.ask_first);
                        })
                        .ok();
                    }
                })
                .detach();
            }
        }
        write_setting(ASK_FIRST_KEY, ask_first.to_string(), cx);
        cx.notify();
    }

    /// Creates the folder when needed, and uses it on this PC from now on.
    pub fn set_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) -> Task<Result<()>> {
        let previous_folder = self.folder.replace(folder.clone());
        let previous_generation = self.generation;
        self.generation = self.generation.wrapping_add(1);
        let previous = (
            self.opened.take(),
            self.server.take(),
            self.sync_status.take(),
            std::mem::take(&mut self.pc_notes),
        );
        let opened = self.open(cx);
        cx.spawn(async move |this, cx| {
            let result = opened
                .await
                .map(|_| ())
                .map_err(|error| anyhow!("{error:#}"));
            let old_to_drop = this.update(cx, |this, cx| {
                let to_drop = if result.is_ok() {
                    let folder = folder.to_string_lossy().into_owned();
                    write_setting(FOLDER_KEY, folder, cx);
                    agent_link::register(&cx.entity(), cx);
                    Some(previous)
                } else {
                    this.folder = previous_folder;
                    this.generation = previous_generation;
                    (this.opened, this.server, this.sync_status, this.pc_notes) = previous;
                    None
                };
                cx.emit(StoreEvent::FolderChanged);
                this.refresh_overview(cx).detach();
                this.sync_with_other_pc(Duration::ZERO, cx);
                cx.notify();
                to_drop
            })?;
            if let Some(old_to_drop) = old_to_drop {
                cx.background_spawn(async move {
                    drop(old_to_drop);
                })
                .detach();
            }
            result
        })
    }

    pub fn open(&mut self, cx: &mut Context<Self>) -> SharedTask<OpenedBrain> {
        if let Some(opened) = &self.opened
            && !matches!(opened.peek(), Some(Err(_)))
        {
            return opened.clone();
        }
        let folder = self.folder.clone();
        let state_dir = self.state_dir.clone();
        let ask_first = self.ask_first;
        let generation = self.generation;
        let this_pc = pc_notes::other_pc(cx).map_or(Pc::Desktop, |other| other.pc.other());
        let events_tx = self.events_tx.clone();
        let opened = cx
            .background_spawn(async move {
                open_brain(
                    folder, &state_dir, ask_first, this_pc, generation, events_tx,
                )
                .map(Arc::new)
                .map_err(Arc::new)
            })
            .shared();
        self.opened = Some(opened.clone());
        opened
    }

    pub(crate) fn agent_server(&mut self, cx: &mut Context<Self>) -> SharedTask<AgentServer> {
        if let Some(server) = &self.server
            && !matches!(server.peek(), Some(Err(_)))
        {
            return server.clone();
        }
        let opened = self.open(cx);
        let server = cx
            .background_spawn(async move {
                let opened = opened.await?;
                AgentServer::start(&opened).map(Arc::new).map_err(Arc::new)
            })
            .shared();
        self.server = Some(server.clone());
        server
    }

    /// Runs file work off the main thread, and opens the folder first if needed.
    pub fn run<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&OpenedBrain) -> Result<T> + Send + 'static,
    ) -> Task<Result<T>> {
        let opened = self.open(cx);
        cx.background_spawn(async move {
            let opened = opened.await.map_err(|error| anyhow!("{error:#}"))?;
            work(&opened)
        })
    }

    pub fn undo(&mut self, id: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.change_agent_write(id, cx, |agent_writes, id| {
            agent_writes.undo(id)?;
            Ok(())
        })
    }

    pub fn approve(&mut self, id: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.change_agent_write(id, cx, |agent_writes, id| {
            agent_writes.approve(id)?;
            Ok(())
        })
    }

    pub fn decline(&mut self, id: String, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.change_agent_write(id, cx, |agent_writes, id| {
            agent_writes.decline(id)?;
            Ok(())
        })
    }

    fn change_agent_write(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
        change: impl FnOnce(&AgentWrites, &str) -> Result<()> + Send + 'static,
    ) -> Task<Result<()>> {
        let resolved_id = id.clone();
        let work = self.run(cx, move |opened| change(&opened.agent_writes, &id));
        cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |_, cx| {
                if result.is_ok() {
                    cx.emit(StoreEvent::AgentWriteResolved(resolved_id));
                }
                cx.emit(StoreEvent::NotesChanged);
            })?;
            result
        })
    }
}

fn write_setting(key: &'static str, value: String, cx: &App) {
    let key_value_store = KeyValueStore::global(cx);
    db::write_and_log(cx, move || async move {
        key_value_store.write_kvp(key.to_string(), value).await
    });
}

fn open_brain(
    folder: Option<PathBuf>,
    state_dir: &Path,
    ask_first: bool,
    this_pc: Pc,
    generation: u64,
    events_tx: UnboundedSender<VersionedBackgroundEvent>,
) -> Result<OpenedBrain> {
    let folder = folder.context("no folder for the notes was chosen")?;
    check_not_inside_repository(&folder)?;
    // Ensure the folder exists before computing `agent_writes_path` so canonicalization
    // produces the same hash on the first run as on later restarts.
    std::fs::create_dir_all(&folder)
        .with_context(|| format!("failed to create notes folder {}", folder.display()))?;
    let is_git_repository = folder.join(".git").exists();
    let writes_path = agent_writes_path(state_dir, &folder);
    let brain = Arc::new(SecondBrain::open(
        SecondBrainConfig::new(folder).with_index_path(writes_path.with_extension("index.sqlite")),
    )?);

    let agent_events_tx = events_tx.clone();
    let agent_writes = Arc::new(AgentWrites::new(
        brain.clone(),
        writes_path,
        ask_first,
        Some(Arc::new(move |write| {
            agent_events_tx
                .unbounded_send(VersionedBackgroundEvent {
                    generation,
                    event: BackgroundEvent::AgentWrote(write.clone()),
                })
                .ok();
        })),
    ));
    let note_sync = NoteSync::open(brain.clone(), state_dir, this_pc)?;
    let git_sync = if is_git_repository && !note_sync.is_on() {
        let sync_events_tx = events_tx.clone();
        match start_git_sync(
            brain.clone(),
            GitSyncConfig::default(),
            Some(Arc::new(move |status| {
                sync_events_tx
                    .unbounded_send(VersionedBackgroundEvent {
                        generation,
                        event: BackgroundEvent::SyncStatusChanged(status),
                    })
                    .ok();
            })),
        ) {
            Ok(coordinator) => {
                events_tx
                    .unbounded_send(VersionedBackgroundEvent {
                        generation,
                        event: BackgroundEvent::SyncStatusChanged(coordinator.status()),
                    })
                    .ok();
                Some(Arc::new(coordinator))
            }
            Err(error) => {
                log::error!("Failed to start Second Brain Git sync: {error:#}");
                events_tx
                    .unbounded_send(VersionedBackgroundEvent {
                        generation,
                        event: BackgroundEvent::SyncStatusChanged(SyncStatus {
                            last_error: Some(error.to_string()),
                            ..SyncStatus::default()
                        }),
                    })
                    .ok();
                None
            }
        }
    } else {
        None
    };
    // Without a watcher the notes still work; edits by other programs then
    // only show up the next time.
    let watcher = brain
        .start_watcher(Some(Arc::new(move |_| {
            events_tx
                .unbounded_send(VersionedBackgroundEvent {
                    generation,
                    event: BackgroundEvent::NotesChanged,
                })
                .ok();
        })))
        .log_err();
    Ok(OpenedBrain {
        brain,
        agent_writes,
        note_sync,
        git_sync: Mutex::new(git_sync),
        _watcher: watcher,
    })
}

fn canonicalize_with_missing_tail(path: &Path) -> PathBuf {
    let mut missing_segments = Vec::new();
    let mut current = path;
    while !current.exists() {
        let Some(name) = current.file_name() else {
            break;
        };
        missing_segments.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent;
    }
    let mut resolved = std::fs::canonicalize(current).unwrap_or_else(|_| current.to_path_buf());
    for segment in missing_segments.into_iter().rev() {
        resolved.push(segment);
    }
    resolved
}

/// Notes inside the repository of a code project could end up on GitHub with it.
fn check_not_inside_repository(folder: &Path) -> Result<()> {
    let resolved = canonicalize_with_missing_tail(folder);
    if resolved.parent().is_none() {
        return Err(anyhow!(
            "cannot use a filesystem root directory as the Second Brain notes folder"
        ));
    }
    let canonical_home = std::fs::canonicalize(paths::home_dir())
        .unwrap_or_else(|_| paths::home_dir().to_path_buf());
    if canonical_home == resolved {
        return Err(anyhow!(
            "choose a dedicated subfolder inside your home directory for Second Brain notes"
        ));
    }
    let repository = resolved
        .ancestors()
        .skip(1)
        .find(|ancestor| ancestor.join(".git").exists());
    if let Some(repository) = repository {
        return Err(anyhow!(
            "this folder is inside the Git project {}. Choose a folder outside your code projects, \
             so that your notes are never published with the code",
            repository.display()
        ));
    }
    if resolved.join(".git").exists()
        && !resolved.join("notes").is_dir()
        && !resolved.join("_meta").is_dir()
    {
        const CODE_PROJECT_MARKERS: &[&str] = &[
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
            "go.mod",
            "pom.xml",
            "CMakeLists.txt",
            "src",
        ];
        if CODE_PROJECT_MARKERS
            .iter()
            .any(|marker| resolved.join(marker).exists())
        {
            return Err(anyhow!(
                "this folder looks like a code repository ({}). Choose a dedicated notes folder \
                 so your notes are never pushed to a code project's Git remote",
                resolved.display()
            ));
        }
    }
    Ok(())
}
