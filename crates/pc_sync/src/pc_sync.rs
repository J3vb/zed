//! Keeps the project list and the chats of two paired PCs the same.
//!
//! The desktop asks the laptop what it has, compares that with what they last
//! agreed on and moves what is different. The laptop only answers, and tells the
//! desktop when something changed.

mod decide;
mod git_files;
mod live_chat;
mod pass;
mod projects;
mod record;
mod session_files;
#[cfg(test)]
mod tests;
mod this_pc;
mod zed_agent_options;

pub use record::ChatLine;

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    sync::Arc,
    time::{Duration, Instant},
};

use agent_client_protocol::v2::schema as acp;
use agent_ui::{ConversationView, thread_metadata_store::ThreadMetadataStore};
use anyhow::{Context as _, Result};
use collections::{HashMap, HashSet};
use db::kvp::KeyValueStore;
use futures::{FutureExt as _, StreamExt as _, channel::mpsc, future::LocalBoxFuture};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, Global, SharedString,
    Subscription, Task, TaskExt as _, WeakEntity, WindowId,
};
use pc_link::{PcKind, PcLink, PcLinkEvent, Status};
use project::git_store::{GitStore, GitStoreEvent};
use serde::{Deserialize, Serialize};
use util::{ResultExt as _, path_list::PathList};
use workspace::MultiWorkspace;

use crate::{
    decide::Index,
    live_chat::{ShownHere, ShownThere},
    pass::{Here, Outcome, Report, Side},
    projects::KnownFolders,
    record::{Item, pack, unpack},
    session_files::{SessionFileMap, SessionFiles},
};
pub use crate::{
    git_files::{ChangedFile, Repository, ensure_no_secrets},
    live_chat::{Files, Moved, other_pc},
    projects::{ProjectFolder, is_same_project},
};

const STORE_KEY: &str = "pc_sync";
const INDEX: &str = "sync/index";
const GET: &str = "sync/get";
const PUT: &str = "sync/put";
const DELETE: &str = "sync/delete";
const AGREED: &str = "sync/agreed";
const CHANGED: &str = "sync/changed";
const LIVE: &str = "sync/chat";

const AFTER_A_CHANGE: Duration = Duration::from_secs(3);
const WHILE_BUSY: Duration = Duration::from_secs(10);
/// Git tells about every file that is saved.
const AFTER_GIT_CHANGED: Duration = Duration::from_secs(2);
/// For what Zed does not notice, such as Claude Code used outside of Zed.
const NOW_AND_THEN: Duration = Duration::from_secs(300);

/// What this PC remembers about one project or chat.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
struct Row {
    /// Tells whether the hash has to be made again.
    stamp: String,
    hash: Option<String>,
    /// The hash that both PCs had the last time.
    agreed: Option<String>,
    is_deleted: bool,
    place: Option<PcKind>,
    #[serde(skip)]
    is_busy: bool,
}

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    /// The PC with which the rows were agreed.
    other_pc: Option<String>,
    rows: BTreeMap<String, Row>,
    folders: BTreeMap<String, PathBuf>,
    projects_folder: Option<PathBuf>,
    this_pc: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SyncStatus {
    /// Not connected, or the PCs have different versions.
    Waiting,
    Syncing {
        left: usize,
    },
    UpToDate,
    Problems,
}

#[derive(Clone, Debug)]
pub struct Problem {
    pub name: SharedString,
    pub reason: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectState {
    Shared,
    Getting,
    NoGitAddress,
}

#[derive(Clone, Debug)]
pub struct Project {
    pub name: SharedString,
    pub state: ProjectState,
}

/// Something that a backup can keep.
#[derive(Clone, Debug)]
pub struct BackupItem {
    pub id: String,
    pub name: SharedString,
    /// The project of a chat.
    pub project: Option<SharedString>,
    pub is_chat: bool,
    /// Stays the same as long as there is nothing new to back up. `None` for a
    /// chat that is there but can not be read now.
    pub hash: Option<String>,
}

struct OpenChat {
    view: WeakEntity<ConversationView>,
    window: AnyWindowHandle,
    _changes: Subscription,
}

pub struct PcSync {
    link: Entity<PcLink>,
    files: SessionFiles,
    /// Where they were the last time that this PC looked.
    session_files: Arc<SessionFileMap>,
    rows: BTreeMap<String, Row>,
    folders: KnownFolders,
    projects_folder: Option<PathBuf>,
    this_pc: String,
    other_pc: Option<String>,
    open_chats: Vec<OpenChat>,
    /// The projects in each window, to notice when one is removed.
    listed: HashMap<WindowId, HashSet<PathList>>,
    project_ids: HashMap<PathList, String>,
    getting: HashSet<String>,
    left: usize,
    is_waiting: bool,
    problems: BTreeMap<String, String>,
    /// With which content it went wrong, to not try the same again and again.
    failed: BTreeMap<String, Option<String>>,
    project_problems: BTreeMap<String, Problem>,
    round: Option<Task<()>>,
    needs_round: bool,
    /// When to look for changes again.
    due: Instant,
    last_round: Option<Instant>,
    wake: mpsc::UnboundedSender<()>,
    _looking: Task<()>,
    /// Chats of this PC that the other one looks at, and the other way around.
    shown_there: HashMap<String, ShownThere>,
    shown_here: HashMap<String, ShownHere>,
    /// Where chats run that are too new to have a row.
    new_chats: HashMap<String, PcKind>,
    moving: HashMap<String, PcKind>,
    working_there: HashSet<String>,
    told_working: BTreeSet<String>,
    /// What Git has to say about the projects of this PC.
    repositories: HashMap<PathList, Vec<Repository>>,
    git_changed: mpsc::UnboundedSender<()>,
    _watching_git: Task<()>,
    /// Waits before chats of the other PC go on here.
    going_on_here: Option<Task<()>>,
    save_task: Task<()>,
    saved: String,
    windows: HashMap<WindowId, Subscription>,
    _subscriptions: Vec<Subscription>,
}

struct GlobalPcSync(Entity<PcSync>);

impl Global for GlobalPcSync {}

pub fn init(cx: &mut App) {
    let Some(link) = PcLink::global(cx) else {
        return;
    };
    let sync = cx.new(|cx| PcSync::new(link, SessionFiles::of_this_pc(), cx));
    cx.set_global(GlobalPcSync(sync));
}

impl PcSync {
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalPcSync>().map(|sync| sync.0.clone())
    }

    fn new(link: Entity<PcLink>, files: SessionFiles, cx: &mut Context<Self>) -> Self {
        let stored: Stored = KeyValueStore::global(cx)
            .read_kvp(STORE_KEY)
            .log_err()
            .flatten()
            .and_then(|stored| serde_json::from_str(&stored).log_err())
            .unwrap_or_default();
        let this_pc = if stored.this_pc.is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            stored.this_pc
        };
        let weak = cx.weak_entity();
        cx.observe_new::<ConversationView>(move |_, window, cx| {
            let Some(window) = window else {
                return;
            };
            let window = window.window_handle();
            let view = cx.weak_entity();
            let entity = cx.entity();
            weak.update(cx, |this, cx| {
                this.open_chats.retain(|chat| chat.view.is_upgradable());
                let changes = cx.observe(&entity, |this, _, cx| this.changed(cx));
                this.open_chats.push(OpenChat {
                    view,
                    window,
                    _changes: changes,
                });
            })
            .ok();
        })
        .detach();
        let weak = cx.weak_entity();
        cx.observe_new::<MultiWorkspace>(move |_, window, cx| {
            let Some(window) = window else {
                return;
            };
            let id = window.window_handle().window_id();
            let entity = cx.entity();
            weak.update(cx, |this, cx| {
                let changes = cx.observe(&entity, |this, _, cx| this.changed(cx));
                this.windows.insert(id, changes);
                this.git_changed.unbounded_send(()).ok();
                this.changed(cx);
            })
            .ok();
        })
        .detach();

        let mut subscriptions = vec![cx.subscribe(&link, |this, _, event, cx| match event {
            PcLinkEvent::Connected => this.connected(cx),
            PcLinkEvent::Disconnected => {
                this.left = 0;
                this.round = None;
                this.connection_lost(cx);
                cx.notify();
            }
            PcLinkEvent::Asked | PcLinkEvent::RoleChanged => {}
        })];
        subscriptions.extend(
            ThreadMetadataStore::try_global(cx)
                .map(|store| cx.observe(&store, |this, _, cx| this.changed(cx))),
        );
        let (git_changed, git_woken) = mpsc::unbounded();
        cx.observe_new::<GitStore>({
            let git_changed = git_changed.clone();
            move |_, _, cx| {
                let git_changed = git_changed.clone();
                let store = cx.entity();
                cx.subscribe(&store, move |_, _, event, _| {
                    if matches!(event, GitStoreEvent::RepositoryUpdated(..)) {
                        // Only fails when Zed is closing.
                        git_changed.unbounded_send(()).ok();
                    }
                })
                .detach();
            }
        })
        .detach();
        let (wake, woken) = mpsc::unbounded();
        let mut this = Self {
            link,
            files,
            rows: stored.rows,
            folders: KnownFolders::new(stored.folders),
            projects_folder: stored.projects_folder,
            this_pc,
            other_pc: stored.other_pc,
            open_chats: Vec::new(),
            listed: HashMap::default(),
            project_ids: HashMap::default(),
            getting: HashSet::default(),
            left: 0,
            is_waiting: false,
            problems: BTreeMap::new(),
            failed: BTreeMap::new(),
            project_problems: BTreeMap::new(),
            session_files: Default::default(),
            round: None,
            needs_round: false,
            due: cx.background_executor().now(),
            last_round: None,
            wake,
            _looking: Self::keep_looking(woken, cx),
            shown_there: HashMap::default(),
            shown_here: HashMap::default(),
            new_chats: HashMap::default(),
            moving: HashMap::default(),
            working_there: HashSet::default(),
            told_working: BTreeSet::new(),
            repositories: HashMap::default(),
            git_changed,
            _watching_git: Self::watch_git(git_woken, cx),
            going_on_here: None,
            save_task: Task::ready(()),
            saved: String::new(),
            windows: HashMap::default(),
            _subscriptions: subscriptions,
        };
        this.answer_the_other_pc(cx);
        Self::find_chats_elsewhere(cx);
        if this.is_connected(cx) {
            this.connected(cx);
        }
        this
    }

    pub fn is_connected(&self, cx: &App) -> bool {
        self.link.read(cx).status() == Status::Connected
    }

    /// `None` without another PC.
    pub fn this_pc(&self, cx: &App) -> Option<PcKind> {
        let link = self.link.read(cx);
        link.paired_pc()?;
        Some(link.this_pc())
    }

    pub fn status(&self, cx: &App) -> SyncStatus {
        if !self.is_connected(cx) {
            SyncStatus::Waiting
        } else if self.left > 0 {
            SyncStatus::Syncing { left: self.left }
        } else if !self.problems.is_empty() || !self.project_problems.is_empty() {
            SyncStatus::Problems
        } else {
            SyncStatus::UpToDate
        }
    }

    /// Chats that the other PC does not have in this form yet.
    pub fn chats_to_sync(&self) -> usize {
        self.rows
            .iter()
            .filter(|(id, row)| this_pc::is_chat(id) && row.is_to_sync())
            .count()
    }

    pub fn is_synced(&self, agent_id: &str, session: &acp::SessionId) -> bool {
        self.rows
            .get(&this_pc::chat_id(agent_id, &session.0))
            .is_none_or(|row| !row.is_to_sync())
    }

    /// Whether a chat of this agent can go to the other PC.
    pub fn can_sync_agent(agent_id: &str) -> bool {
        this_pc::can_sync_agent(agent_id)
    }

    /// The PC on which a chat runs.
    pub fn place(&self, agent_id: &str, session: &acp::SessionId) -> Option<PcKind> {
        let id = this_pc::chat_id(agent_id, &session.0);
        let new = self.new_chats.get(&id).copied();
        new.or_else(|| self.rows.get(&id)?.place)
    }

    pub fn problems(&self, cx: &App) -> Vec<Problem> {
        let chats = self.problems.iter().map(|(id, reason)| Problem {
            name: this_pc::chat_name(id, cx).unwrap_or_else(|| "A project or chat".into()),
            reason: reason.clone().into(),
        });
        self.project_problems
            .values()
            .cloned()
            .chain(chats)
            .collect()
    }

    /// Whether [`PcSync::backup_items`] is complete. Just after Zed starts it is not.
    pub fn is_ready_for_backup(&self, cx: &App) -> bool {
        ThreadMetadataStore::try_global(cx).is_some_and(|store| store.read(cx).is_loaded())
    }

    /// Every project and chat of this PC.
    pub fn backup_items(&self, cx: &App) -> Vec<BackupItem> {
        self.rows
            .iter()
            .filter(|(id, row)| row.hash.is_some() || (this_pc::is_chat(id) && !row.is_deleted))
            .filter_map(|(id, row)| {
                let is_chat = this_pc::is_chat(id);
                let name = if is_chat {
                    this_pc::chat_name(id, cx)?
                } else {
                    let (paths, _) = self.project_ids.iter().find(|(_, known)| *known == id)?;
                    project_name(paths)
                };
                Some(BackupItem {
                    id: id.clone(),
                    name,
                    project: this_pc::chat_project(id, cx),
                    is_chat,
                    hash: row.hash.clone(),
                })
            })
            .collect()
    }

    /// The whole project or chat, compressed. Approvals, folders of this PC and
    /// unsent text are not in it.
    pub fn export(&self, id: &str, cx: &mut Context<Self>) -> Task<Result<Vec<u8>>> {
        let this = ThisPc(cx.entity());
        let id = id.to_string();
        cx.spawn(async move |_, cx| {
            let item = this.get(&id, cx).await?;
            cx.background_spawn(async move { pack(&item) }).await
        })
    }

    /// What was said in a chat from [`PcSync::export`], to show it.
    pub fn read_exported_chat(exported: &[u8]) -> Result<Vec<ChatLine>> {
        match unpack::<Item>(exported)? {
            Item::Chat(chat) => Ok(chat.lines()),
            Item::Project(_) => Ok(Vec::new()),
        }
    }

    /// Puts something from [`PcSync::export`] back. A chat comes back as a new
    /// one, so it never replaces a chat that is there now.
    pub fn restore_as_copy(
        &self,
        exported: Vec<u8>,
        name_suffix: &str,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let this = ThisPc(cx.entity());
        let name_suffix = name_suffix.to_string();
        cx.spawn(async move |_, cx| {
            let item = cx
                .background_spawn(async move { unpack::<Item>(&exported) })
                .await?;
            this.restore(item, &name_suffix, cx).await
        })
    }

    pub fn is_paired(&self, cx: &App) -> bool {
        self.link.read(cx).paired_pc().is_some()
    }

    pub fn projects(&self) -> Vec<Project> {
        let mut projects: Vec<Project> = self
            .project_ids
            .iter()
            .map(|(paths, id)| Project {
                name: project_name(paths),
                state: if self.getting.iter().any(|key| id.contains(key)) {
                    ProjectState::Getting
                } else if id.contains("git:") {
                    ProjectState::Shared
                } else {
                    ProjectState::NoGitAddress
                },
            })
            .collect();
        projects.sort_by_key(|project| project.name.to_lowercase());
        projects
    }

    /// Where projects from the other PC go.
    pub fn projects_folder(&self) -> PathBuf {
        if let Some(folder) = &self.projects_folder {
            return folder.clone();
        }
        // Next to where most projects of this PC already are.
        let mut counts: BTreeMap<&Path, usize> = BTreeMap::new();
        for parent in self
            .listed
            .values()
            .flatten()
            .flat_map(|paths| paths.paths())
            .filter_map(|path| path.parent())
        {
            *counts.entry(parent).or_default() += 1;
        }
        counts
            .into_iter()
            .max_by_key(|(_, count)| *count)
            .map(|(folder, _)| folder.to_path_buf())
            .unwrap_or_else(|| util::paths::home_dir().join("Projects"))
    }

    pub fn set_projects_folder(&mut self, folder: PathBuf, cx: &mut Context<Self>) {
        self.projects_folder = Some(folder);
        self.save(cx);
        cx.notify();
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let stored = Stored {
            other_pc: self.other_pc.clone(),
            rows: self.rows.clone(),
            folders: self
                .folders
                .iter()
                .map(|(key, path)| (key.clone(), path.clone()))
                .collect(),
            projects_folder: self.projects_folder.clone(),
            this_pc: self.this_pc.clone(),
        };
        let Some(stored) = serde_json::to_string(&stored).log_err() else {
            return;
        };
        if stored == self.saved {
            return;
        }
        self.saved = stored.clone();
        let store = KeyValueStore::global(cx);
        let previous = std::mem::replace(&mut self.save_task, Task::ready(()));
        self.save_task = cx.background_spawn(async move {
            // In this order, or an older state could end up on disk.
            previous.await;
            store.write_kvp(STORE_KEY.into(), stored).await.log_err();
        });
    }

    fn connected(&mut self, cx: &mut Context<Self>) {
        let other_pc = self.link.read(cx).paired_pc().map(|pc| pc.id.to_string());
        if self.other_pc != other_pc {
            // Nothing was agreed with this PC yet.
            self.other_pc = other_pc;
            self.rows.retain(|_, row| !row.is_deleted);
            for row in self.rows.values_mut() {
                row.agreed = None;
            }
            self.save(cx);
        }
        self.project_problems.clear();
        self.failed.clear();
        self.show_again(cx);
        self.start_round(cx);
        cx.notify();
    }

    /// Something on this PC may be different now.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.look_again_in(AFTER_A_CHANGE, cx);
    }

    /// Only makes it earlier, because an agent that works changes something all the time.
    fn look_again_in(&mut self, time: Duration, cx: &mut Context<Self>) {
        let due = cx.background_executor().now() + time;
        if due < self.due {
            self.due = due;
            self.wake.unbounded_send(()).log_err();
        }
    }

    fn keep_looking(mut woken: mpsc::UnboundedReceiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let now = cx.background_executor().now();
                let Ok(wait) = this.update(cx, |this, _| {
                    let wait = this.due.saturating_duration_since(now);
                    if wait.is_zero() {
                        this.due = now + NOW_AND_THEN;
                    }
                    wait
                }) else {
                    return;
                };
                if !wait.is_zero() {
                    let timer = cx.background_executor().timer(wait);
                    futures::select_biased! {
                        _ = woken.next() => {}
                        _ = timer.fuse() => {}
                    }
                    continue;
                }
                let Ok(refreshed) = this.update(cx, |this, cx| {
                    this.notice_removed_projects(cx);
                    this_pc::refresh(cx.entity(), cx)
                }) else {
                    return;
                };
                refreshed.await.log_err();
                if this.update(cx, |this, cx| this.after_refresh(cx)).is_err() {
                    return;
                }
            }
        })
    }

    fn after_refresh(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
        self.tell_what_works(cx);
        self.open_in_the_right_place(cx);
        cx.notify();
        if self.is_waiting || self.rows.values().any(|row| row.is_busy) {
            self.look_again_in(WHILE_BUSY, cx);
        }
        if !self.is_connected(cx) {
            return;
        }
        let has_changes = self.rows.iter().any(|(id, row)| {
            row.is_to_sync() && !row.is_busy && self.failed.get(id) != Some(&row.hash)
        });
        if self.link.read(cx).is_server() {
            if has_changes {
                self.link
                    .update(cx, |link, cx| link.request(CHANGED, Vec::new(), cx))
                    .detach_and_log_err(cx);
            }
            return;
        }
        let now = cx.background_executor().now();
        let is_time = self
            .last_round
            .is_none_or(|last| now.saturating_duration_since(last) >= NOW_AND_THEN);
        if is_time {
            self.failed.clear();
        }
        if has_changes || self.is_waiting || is_time {
            self.start_round(cx);
        }
    }

    /// Only the client does this.
    fn start_round(&mut self, cx: &mut Context<Self>) {
        if self.link.read(cx).is_server() || !self.is_connected(cx) {
            return;
        }
        if self.round.is_some() {
            self.needs_round = true;
            return;
        }
        self.needs_round = false;
        self.last_round = Some(cx.background_executor().now());
        let here = ThisPc(cx.entity());
        let there = OtherPc(self.link.clone());
        self.round = Some(cx.spawn(async move |this, cx| {
            let link = there.0.clone();
            let is_connected = move |cx: &mut AsyncApp| {
                link.read_with(cx, |link, _| link.status() == Status::Connected)
            };
            let report = pass::run(&here, &there, &is_connected, cx).await;
            let agreed = here.agreed(cx);
            match pack(&agreed) {
                Ok(body) => {
                    let told = link_request(&there.0, AGREED, body, cx);
                    told.await.log_err();
                }
                Err(error) => log::error!("my pcs: {error:#}"),
            }
            this.update(cx, |this, cx| this.round_ended(report, cx))
                .ok();
        }));
    }

    fn round_ended(&mut self, report: Result<Report>, cx: &mut Context<Self>) {
        self.round = None;
        self.left = 0;
        let again = match report {
            Ok(report) => {
                self.failed = report
                    .problems
                    .keys()
                    .map(|id| {
                        (
                            id.clone(),
                            self.rows.get(id).and_then(|row| row.hash.clone()),
                        )
                    })
                    .collect();
                self.problems = report.problems;
                self.is_waiting = report.waiting > 0;
                if self.is_waiting {
                    self.look_again_in(WHILE_BUSY, cx);
                }
                report.again || self.needs_round
            }
            Err(error) => {
                log::warn!("my pcs: syncing stopped: {error:#}");
                false
            }
        };
        self.save(cx);
        self.open_in_the_right_place(cx);
        if again {
            self.look_again_in(Duration::from_millis(200), cx);
        }
        cx.notify();
    }

    fn watch_git(mut woken: mpsc::UnboundedReceiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                let Ok(looking) = this.update(cx, |this, cx| this.look_at_git(cx)) else {
                    return;
                };
                looking.await;
                let timer = cx.background_executor().timer(NOW_AND_THEN);
                futures::select_biased! {
                    event = woken.next() => if event.is_none() { return },
                    _ = timer.fuse() => {}
                }
                cx.background_executor().timer(AFTER_GIT_CHANGED).await;
                while woken.try_recv().is_ok() {}
            }
        })
    }

    /// Looks what the projects on this PC have that the other PC can not see.
    pub fn look_at_git(&mut self, cx: &mut Context<Self>) -> Task<()> {
        if !self.is_paired(cx) {
            self.repositories.clear();
            return Task::ready(());
        }
        let projects: HashSet<PathList> = Self::listed_now(cx).into_values().flatten().collect();
        let looking = cx.background_spawn(async move {
            let mut result = HashMap::default();
            for project in projects {
                match git_files::look(project.paths()).await {
                    Ok(repositories) => {
                        result.insert(project, repositories);
                    }
                    Err(error) => log::debug!("my pcs: no answer from Git: {error:#}"),
                }
            }
            result
        });
        cx.spawn(async move |this, cx| {
            let repositories = looking.await;
            this.update(cx, |this, cx| {
                if this.repositories != repositories {
                    this.repositories = repositories;
                    cx.notify();
                }
            })
            .ok();
        })
    }

    /// The projects in the list of projects, by folder.
    pub fn project_list(cx: &App) -> Vec<PathList> {
        let projects: HashSet<PathList> = Self::listed_now(cx).into_values().flatten().collect();
        let mut projects: Vec<PathList> = projects.into_iter().collect();
        projects.sort_by(|one, other| one.paths().cmp(other.paths()));
        projects
    }

    /// Describes these projects in a way that both PCs understand.
    pub fn describe(
        &self,
        projects: Vec<PathList>,
        cx: &App,
    ) -> Task<Vec<(PathList, Vec<ProjectFolder>)>> {
        let known = self.folders.clone();
        let this_pc = self.this_pc.clone();
        cx.background_spawn(async move {
            projects
                .into_iter()
                .map(|project| {
                    let folders = project
                        .ordered_paths()
                        .map(|path| known.describe(path, &this_pc))
                        .collect();
                    (project, folders)
                })
                .collect()
        })
    }

    /// Where these projects are on this PC, in the same order. `None` for one that
    /// is not here.
    pub fn find_here(
        &self,
        projects: Vec<Vec<ProjectFolder>>,
        cx: &App,
    ) -> Task<Vec<Option<PathList>>> {
        let known = self.folders.clone();
        let listed = self.describe(Self::project_list(cx), cx);
        cx.background_spawn(async move {
            let listed = listed.await;
            projects
                .iter()
                .map(|folders| {
                    listed
                        .iter()
                        .find(|(_, here)| is_same_project(here, folders))
                        .map(|(paths, _)| paths.clone())
                        .or_else(|| known.find(folders))
                })
                .collect()
        })
    }

    /// The folder of a project of the other PC, which is made when it is new here.
    pub fn get_folder(
        &self,
        folder: ProjectFolder,
        cx: &mut Context<Self>,
    ) -> Task<Result<PathBuf>> {
        cx.spawn(async move |this, cx| {
            let this = this.upgrade().context("Zed is closing")?;
            let paths = this_pc::local_paths(&this, vec![folder.clone()], false, cx).await?;
            let path = paths
                .paths()
                .first()
                .cloned()
                .context("this project has no folder")?;
            cx.background_spawn(async move {
                projects::get_project(&folder, &path).await?;
                Ok(path)
            })
            .await
        })
    }

    /// The repositories of a project with something that is not in Git yet.
    pub fn not_in_git(&self, project: &PathList) -> Vec<Repository> {
        self.repositories
            .get(project)
            .into_iter()
            .flatten()
            .filter(|repository| !repository.is_in_git())
            .cloned()
            .collect()
    }

    pub fn all_not_in_git(&self) -> Vec<Repository> {
        let mut result: Vec<Repository> = Vec::new();
        for repository in self.repositories.values().flatten() {
            if !repository.is_in_git() && !result.contains(repository) {
                result.push(repository.clone());
            }
        }
        result.sort_by(|one, other| one.name.cmp(&other.name));
        result
    }

    /// Commits and pushes everything of every project on this PC.
    pub fn commit_and_push_all(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        let from = self.link.read(cx).this_pc().lowercase();
        let paths: Vec<PathBuf> = self
            .repositories
            .iter()
            .filter(|(_, repositories)| repositories.iter().any(|one| !one.is_in_git()))
            .flat_map(|(project, _)| project.paths().to_vec())
            .collect();
        let pushing =
            cx.background_spawn(async move { git_files::commit_and_push(&paths, from).await });
        cx.spawn(async move |this, cx| {
            let result = pushing.await;
            this.update(cx, |this, cx| this.look_at_git(cx))?.await;
            result.map(|_| ())
        })
    }

    fn answer_the_other_pc(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let answer = move |work: fn(ThisPc, Vec<u8>, &mut AsyncApp) -> Answer| {
            let this = this.clone();
            move |body: Vec<u8>, cx: &mut App| {
                let Some(this) = this.upgrade() else {
                    return Task::ready(Err(anyhow::anyhow!("Zed is closing")));
                };
                cx.spawn(async move |cx| work(ThisPc(this), body, cx).await)
            }
        };
        self.link.update(cx, |link, _| {
            link.handle(
                INDEX,
                answer(|this, _, cx| {
                    let index = this.index(cx);
                    let packing = cx.background_executor().clone();
                    async move {
                        let index = index.await?;
                        packing.spawn(async move { pack(&index) }).await
                    }
                    .boxed_local()
                }),
            );
            link.handle(
                GET,
                answer(|this, body, cx| {
                    let item = unpack::<String>(&body).map(|id| this.get(&id, cx));
                    let packing = cx.background_executor().clone();
                    async move {
                        let item = item?.await?;
                        packing.spawn(async move { pack(&item) }).await
                    }
                    .boxed_local()
                }),
            );
            link.handle(
                PUT,
                answer(|this, body, cx| {
                    let mut cx = cx.clone();
                    async move {
                        let (id, expected, item) = cx
                            .background_executor()
                            .spawn(async move { unpack::<(String, Option<String>, Item)>(&body) })
                            .await?;
                        let hash = item.hash();
                        let outcome = this.put(&id, item, expected, &mut cx).await?;
                        if outcome == Outcome::Done {
                            this.agree(&id, Some(hash), &mut cx);
                        }
                        pack(&outcome)
                    }
                    .boxed_local()
                }),
            );
            link.handle(
                DELETE,
                answer(|this, body, cx| {
                    let mut cx = cx.clone();
                    async move {
                        let (id, expected) = unpack::<(String, String)>(&body)?;
                        let outcome = this.delete(&id, expected, &mut cx).await?;
                        if outcome == Outcome::Done {
                            this.agree(&id, None, &mut cx);
                        }
                        pack(&outcome)
                    }
                    .boxed_local()
                }),
            );
            link.handle(
                AGREED,
                answer(|this, body, cx| {
                    let agreed = unpack::<BTreeMap<String, String>>(&body);
                    let result = agreed.map(|agreed| {
                        this.0.update(cx, |this, cx| {
                            for (id, row) in &mut this.rows {
                                row.agreed = agreed.get(id).cloned();
                            }
                            this.rows
                                .retain(|_, row| row.hash.is_some() || row.agreed.is_some());
                            this.save(cx);
                            this.open_in_the_right_place(cx);
                            cx.notify();
                        });
                        Vec::new()
                    });
                    async move { result }.boxed_local()
                }),
            );
            link.handle(
                LIVE,
                answer(|this, body, cx| live_chat::answer(this.0, body, cx)),
            );
            link.handle(
                CHANGED,
                answer(|this, _, cx| {
                    this.0.update(cx, |this, cx| this.start_round(cx));
                    async move { Ok(Vec::new()) }.boxed_local()
                }),
            );
        });
    }
}

fn project_name(paths: &PathList) -> SharedString {
    let names: Vec<_> = paths
        .ordered_paths()
        .filter_map(|path| path.file_name())
        .map(|name| name.to_string_lossy())
        .collect();
    names.join(", ").into()
}

impl Row {
    fn is_to_sync(&self) -> bool {
        self.hash != self.agreed
    }
}

type Answer = LocalBoxFuture<'static, Result<Vec<u8>>>;

fn link_request(
    link: &Entity<PcLink>,
    channel: &'static str,
    body: Vec<u8>,
    cx: &mut AsyncApp,
) -> Task<Result<Vec<u8>>> {
    link.update(cx, |link, cx| link.request(channel, body, cx))
}

#[derive(Clone)]
struct ThisPc(Entity<PcSync>);

struct OtherPc(Entity<PcLink>);

impl OtherPc {
    fn ask<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        channel: &'static str,
        body: impl Serialize + Send + 'static,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<T>> {
        let link = self.0.clone();
        let mut cx = cx.clone();
        async move {
            let background = cx.background_executor().clone();
            let body = background.spawn(async move { pack(&body) }).await?;
            let answer = link_request(&link, channel, body, &mut cx).await?;
            background.spawn(async move { unpack(&answer) }).await
        }
        .boxed_local()
    }
}

impl Side for OtherPc {
    fn index(&self, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Index>> {
        self.ask(INDEX, (), cx)
    }

    fn get(&self, id: &str, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Item>> {
        self.ask(GET, id.to_string(), cx)
    }

    fn put(
        &self,
        id: &str,
        item: Item,
        expected: Option<String>,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        self.ask(PUT, (id.to_string(), expected, item), cx)
    }

    fn delete(
        &self,
        id: &str,
        expected: String,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        self.ask(DELETE, (id.to_string(), expected), cx)
    }
}
