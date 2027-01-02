//! Reads and writes the projects and chats of this PC.

use std::{fs, path::PathBuf};

use agent::{DbThread, ThreadStore, ZED_AGENT_ID};
use agent_ui::thread_metadata_store::{ThreadMetadata, WorktreePaths};
use anyhow::{Context as _, bail};
use collections::HashSet;
use project::{AgentId, ProjectGroupKey};
use workspace::MultiWorkspace;

use super::*;
use crate::decide::ItemState;
use crate::{
    projects::{ProjectFolder, get_project},
    record::{Chat, Content, ZedThread},
    session_files::FileAgent,
};

const CHAT: &str = "chat:";
const PROJECT: &str = "project:";

pub fn chat_id(agent_id: &str, session: &str) -> String {
    format!("{CHAT}{agent_id}:{session}")
}

pub fn is_chat(id: &str) -> bool {
    id.starts_with(CHAT)
}

fn project_id(folders: &[ProjectFolder]) -> String {
    let keys: Vec<&str> = folders.iter().map(|folder| folder.key.as_str()).collect();
    format!("{PROJECT}{}", keys.join("|"))
}

/// Whether a project had this id before one of its folders got a Git address.
fn is_old_project_id(id: &str, folders: &[ProjectFolder]) -> bool {
    fn matches(rest: &str, folders: &[ProjectFolder]) -> bool {
        let Some((folder, others)) = folders.split_first() else {
            return false;
        };
        std::iter::once(&folder.key)
            .chain(&folder.old_keys)
            .filter_map(|key| rest.strip_prefix(key.as_str()))
            .any(|rest| {
                if others.is_empty() {
                    rest.is_empty()
                } else {
                    rest.strip_prefix('|')
                        .is_some_and(|rest| matches(rest, others))
                }
            })
    }
    id.strip_prefix(PROJECT)
        .is_some_and(|keys| matches(keys, folders))
        && id != project_id(folders)
}

pub fn chat_name(id: &str, cx: &App) -> Option<SharedString> {
    metadata_of(id, cx).map(|metadata| metadata.display_title())
}

pub fn chat_project(id: &str, cx: &App) -> Option<SharedString> {
    let metadata = metadata_of(id, cx)?;
    let folder = metadata.main_worktree_paths().paths().first()?;
    Some(folder.file_name()?.to_string_lossy().into_owned().into())
}

pub(super) fn metadata_of(id: &str, cx: &App) -> Option<ThreadMetadata> {
    let (_, session) = id.strip_prefix(CHAT)?.rsplit_once(':')?;
    let session = acp::SessionId::new(session.to_string());
    ThreadMetadataStore::try_global(cx)?
        .read(cx)
        .entry_by_session(&session)
        // Zed keeps finding a chat under a session that it no longer has.
        .filter(|metadata| metadata.session_id.as_ref() == Some(&session))
        .cloned()
}

/// Which chats can work on the other PC. Other agents keep them in places that
/// Zed does not know.
fn can_sync(metadata: &ThreadMetadata) -> bool {
    let agent_id = metadata.agent_id.as_ref();
    metadata.session_id.is_some()
        && metadata.remote_connection.is_none()
        && !metadata.main_worktree_paths().is_empty()
        && can_sync_agent(agent_id)
}

pub fn can_sync_agent(agent_id: &str) -> bool {
    agent_id == ZED_AGENT_ID.as_ref() || FileAgent::from_agent_id(agent_id).is_some()
}

impl PcSync {
    pub(super) fn is_busy(&self, metadata: &ThreadMetadata, cx: &App) -> bool {
        self.view_of(metadata, cx)
            .is_some_and(|(view, _)| view.read(cx).is_generating(cx))
    }

    pub(super) fn view_of(
        &self,
        metadata: &ThreadMetadata,
        cx: &App,
    ) -> Option<(Entity<ConversationView>, AnyWindowHandle)> {
        self.open_chats
            .iter()
            .filter_map(|chat| Some((chat.view.upgrade()?, chat.window)))
            .find(|(view, _)| view.read(cx).parent_id() == metadata.thread_id)
    }

    /// Projects per window. A window that is in use right now is left out.
    pub(super) fn listed_now(cx: &App) -> HashMap<WindowId, HashSet<PathList>> {
        cx.windows()
            .into_iter()
            .filter_map(|window| {
                let window = window.downcast::<MultiWorkspace>()?;
                let projects = window
                    .read(cx)
                    .ok()?
                    .project_group_keys()
                    .into_iter()
                    .filter(|key| key.host().is_none())
                    .map(|key| key.path_list().clone())
                    .collect();
                Some((window.window_id(), projects))
            })
            .collect()
    }

    /// A project that is gone from a window that is still open was removed by
    /// someone. A closed window says nothing.
    pub(super) fn notice_removed_projects(&mut self, cx: &mut Context<Self>) {
        let now = Self::listed_now(cx);
        let everywhere: HashSet<&PathList> = now.values().flatten().collect();
        let removed: Vec<PathList> = self
            .listed
            .iter()
            .filter_map(|(window, before)| Some((now.get(window)?, before)))
            .flat_map(|(now, before)| before.difference(now))
            .filter(|paths| !everywhere.contains(paths))
            .cloned()
            .collect();
        for paths in removed {
            if let Some(row) = self
                .project_ids
                .get(&paths)
                .and_then(|id| self.rows.get_mut(id))
            {
                row.hash = None;
                row.is_deleted = true;
            }
        }
        self.listed = now;
        self.windows
            .retain(|window, _| cx.windows().iter().any(|open| open.window_id() == *window));
    }
}

/// Looks at every project and chat, and makes a new hash for what is different.
pub fn refresh(sync: Entity<PcSync>, cx: &mut App) -> Task<Result<()>> {
    let Some(store) = ThreadMetadataStore::try_global(cx) else {
        return Task::ready(Ok(()));
    };
    if !store.read(cx).is_loaded() {
        return Task::ready(Err(anyhow::anyhow!("the chats are still loading")));
    }
    let threads_loaded = ThreadStore::global(cx).read(cx).reload_task();
    cx.spawn(async move |cx| {
        threads_loaded.await;
        let (files, folders, this_pc, projects) = sync.read_with(cx, |sync, _| {
            let projects: HashSet<PathList> = sync.listed.values().flatten().cloned().collect();
            (
                sync.files.clone(),
                sync.folders.clone(),
                sync.this_pc.clone(),
                projects,
            )
        });
        let (session_files, projects) = cx
            .background_spawn(async move {
                let projects: Vec<(PathList, Vec<ProjectFolder>)> = projects
                    .into_iter()
                    .map(|paths| {
                        let folders = paths
                            .ordered_paths()
                            .map(|path| folders.describe(path, &this_pc))
                            .collect();
                        (paths, folders)
                    })
                    .collect();
                (Arc::new(files.scan()), projects)
            })
            .await;

        let to_read = sync.update(cx, |sync, cx| {
            sync.session_files = session_files;
            sync.project_ids.clear();
            let mut listed_ids = HashSet::default();
            let mut old_ids = HashSet::default();
            for (paths, folders) in projects {
                let id = project_id(&folders);
                old_ids.extend(
                    sync.rows
                        .keys()
                        .filter(|id| is_old_project_id(id, &folders))
                        .cloned(),
                );
                for (path, folder) in paths.ordered_paths().zip(folders) {
                    sync.folders.insert(folder.key, path.clone());
                }
                listed_ids.insert(id.clone());
                sync.project_ids.insert(paths, id);
            }
            for id in old_ids.difference(&listed_ids) {
                if let Some(row) = sync.rows.get_mut(id) {
                    row.hash = None;
                    row.is_deleted = true;
                }
            }
            sync.refresh_rows(listed_ids, cx)
        });
        for (id, stamp, metadata) in to_read {
            let chat = cx.update(|cx| read_chat(&sync, metadata, false, cx)).await;
            let hash = match chat {
                Ok(chat) => Some(cx.background_spawn(async move { chat.hash() }).await),
                Err(error) => {
                    log::debug!("my pcs: {id} can not be read here: {error:#}");
                    None
                }
            };
            sync.update(cx, |sync, _| {
                if let Some(row) = sync.rows.get_mut(&id) {
                    row.stamp = stamp;
                    row.hash = hash;
                }
            });
        }
        Ok(())
    })
}

impl PcSync {
    /// Returns the chats that have to be read again, with their stamp.
    fn refresh_rows(
        &mut self,
        listed_ids: HashSet<String>,
        cx: &mut Context<Self>,
    ) -> Vec<(String, String, ThreadMetadata)> {
        let this_pc = self.link.read(cx).this_pc();
        let threads = ThreadStore::global(cx);
        let threads = threads.read(cx);
        let store = ThreadMetadataStore::global(cx);
        let mut to_read = Vec::new();
        let mut known = HashSet::default();
        for metadata in store.read(cx).entries().filter(|chat| can_sync(chat)) {
            let Some(session) = &metadata.session_id else {
                continue;
            };
            let agent_id = metadata.agent_id.as_ref();
            let id = chat_id(agent_id, &session.0);
            let content = match FileAgent::from_agent_id(agent_id) {
                Some(agent) => self
                    .session_files
                    .get(&(agent, session.0.to_string()))
                    .map(|file| file.stamp.clone()),
                None => threads
                    .thread_from_session_id(session)
                    .map(|thread| thread.updated_at.to_rfc3339()),
            };
            let stamp = format!(
                "{}|{}|{}",
                content.unwrap_or_default(),
                metadata.archived,
                metadata.display_title()
            );
            known.insert(id.clone());
            let is_busy = self.is_busy(metadata, cx);
            let row = self.rows.entry(id.clone()).or_insert_with(|| Row {
                place: Some(this_pc),
                ..Row::default()
            });
            row.is_deleted = false;
            row.is_busy = is_busy;
            if row.stamp != stamp && !is_busy {
                to_read.push((id, stamp, metadata.clone()));
            }
        }
        for id in &listed_ids {
            let row = self.rows.entry(id.clone()).or_default();
            row.hash = Some("1".into());
            row.is_deleted = false;
        }
        for (id, row) in &mut self.rows {
            if is_chat(id) {
                if !known.contains(id) {
                    row.is_deleted = true;
                    row.is_busy = false;
                    row.hash = None;
                    row.stamp.clear();
                }
            } else if !listed_ids.contains(id) {
                row.hash = None;
            }
        }
        self.rows
            .retain(|id, row| known.contains(id) || row.hash.is_some() || row.agreed.is_some());
        to_read
    }
}

pub(super) fn read_chat(
    sync: &Entity<PcSync>,
    metadata: ThreadMetadata,
    with_project: bool,
    cx: &mut App,
) -> Task<Result<Chat>> {
    let Some(session) = metadata.session_id.clone() else {
        return Task::ready(Err(anyhow::anyhow!("this chat has not started")));
    };
    let sync = sync.read(cx);
    let id = chat_id(metadata.agent_id.as_ref(), &session.0);
    let place = sync
        .rows
        .get(&id)
        .and_then(|row| row.place)
        .unwrap_or_else(|| sync.link.read(cx).this_pc());
    let files = sync.files.clone();
    let session_files = sync.session_files.clone();
    let folders = sync.folders.clone();
    let this_pc = sync.this_pc.clone();
    let zed_threads = match FileAgent::from_agent_id(metadata.agent_id.as_ref()) {
        Some(_) => None,
        None => {
            let store = ThreadStore::global(cx);
            Some(store.update(cx, |store, cx| {
                store.load_thread_with_subagents(session.clone(), cx)
            }))
        }
    };
    cx.background_spawn(async move {
        let content = match (
            FileAgent::from_agent_id(metadata.agent_id.as_ref()),
            zed_threads,
        ) {
            (Some(agent), _) => {
                let file = session_files
                    .get(&(agent, session.0.to_string()))
                    .context("the agent does not have this chat on this PC")?;
                Content::Files(files.read(agent, &session.0, file)?)
            }
            (None, Some(threads)) => Content::Zed(
                threads
                    .await?
                    .into_iter()
                    .map(|(session, mut thread)| {
                        thread.clear_what_belongs_to_this_pc();
                        Ok(ZedThread {
                            session_id: session.0.to_string(),
                            thread: serde_json::to_value(thread)?,
                        })
                    })
                    .collect::<Result<_>>()?,
            ),
            (None, None) => bail!("an agent that Zed can not sync"),
        };
        let project = if with_project {
            metadata
                .main_worktree_paths()
                .ordered_paths()
                .map(|path| folders.describe(path, &this_pc))
                .collect()
        } else {
            Vec::new()
        };
        Ok(Chat {
            thread_id: metadata.thread_id,
            session_id: session.0.to_string(),
            agent_id: metadata.agent_id.to_string(),
            title: metadata.title.map(|title| title.to_string()),
            title_override: metadata.title_override.map(|title| title.to_string()),
            updated_at: metadata.updated_at,
            created_at: metadata.created_at,
            interacted_at: metadata.interacted_at,
            is_archived: metadata.archived,
            project,
            place,
            content,
        })
    })
}

/// The folders of a project on this PC. They exist when this is done, empty or not.
pub(super) async fn local_paths(
    sync: &Entity<PcSync>,
    folders: Vec<ProjectFolder>,
    make_them: bool,
    cx: &mut AsyncApp,
) -> Result<PathList> {
    let (mut known, projects_folder) =
        sync.read_with(cx, |sync, _| (sync.folders.clone(), sync.projects_folder()));
    let (known, paths) = cx
        .background_spawn(async move {
            let paths = folders
                .iter()
                .map(|folder| {
                    let path = known.path_for(folder, &projects_folder)?;
                    if make_them {
                        fs::create_dir_all(&path)
                            .with_context(|| format!("making the folder {}", path.display()))?;
                    }
                    Ok(path)
                })
                .collect::<Result<Vec<PathBuf>>>()?;
            anyhow::Ok((known, PathList::new(&paths)))
        })
        .await?;
    sync.update(cx, |sync, _| sync.folders = known);
    Ok(paths)
}

impl ThisPc {
    /// Returns the id and hash of the copy.
    async fn put_copy(&self, copy: Chat, cx: &mut AsyncApp) -> Result<(String, String)> {
        let id = chat_id(&copy.agent_id, &copy.session_id);
        let hash = copy.hash();
        self.put_chat(id.clone(), copy, None, cx).await?;
        Ok((id, hash))
    }

    pub(super) async fn restore(
        &self,
        item: Item,
        name_suffix: &str,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        match item {
            Item::Chat(chat) => {
                self.put_copy(chat.into_copy(name_suffix), cx).await?;
            }
            Item::Project(folders) => {
                let outcome = self.put_project(project_id(&folders), folders, cx).await?;
                anyhow::ensure!(outcome == Outcome::Done, "open a Zed window first");
            }
        }
        Ok(())
    }

    async fn put_project(
        &self,
        id: String,
        folders: Vec<ProjectFolder>,
        cx: &mut AsyncApp,
    ) -> Result<Outcome> {
        let sync = &self.0;
        let has_window = cx.update(|cx| {
            cx.windows()
                .iter()
                .any(|window| window.downcast::<MultiWorkspace>().is_some())
        });
        if !has_window {
            return Ok(Outcome::InUse);
        }
        anyhow::ensure!(!folders.is_empty(), "a project without a folder");
        let paths = local_paths(sync, folders.clone(), true, cx).await?;
        let was_added = cx.update(|cx| {
            let is_listed = PcSync::listed_now(cx)
                .values()
                .any(|projects| projects.contains(&paths));
            if is_listed {
                return true;
            }
            // Next to the other projects, not in an empty window behind them.
            let active = cx.active_window();
            let mut windows: Vec<_> = cx
                .windows()
                .into_iter()
                .filter_map(|window| window.downcast::<MultiWorkspace>())
                .collect();
            windows.sort_by_key(|window| {
                let count = window
                    .read(cx)
                    .map_or(0, |window| window.project_group_keys().len());
                let is_active = active.is_some_and(|active| active == (*window).into());
                std::cmp::Reverse((count, is_active))
            });
            windows.into_iter().any(|window| {
                window
                    .update(cx, |multi_workspace, _, cx| {
                        let key = ProjectGroupKey::new(None, paths.clone());
                        multi_workspace.add_project_group(key, cx);
                    })
                    .is_ok()
            })
        });
        if !was_added {
            return Ok(Outcome::InUse);
        }
        sync.update(cx, |sync, cx| {
            sync.project_ids.insert(paths.clone(), id.clone());
            let row = sync.rows.entry(id).or_default();
            row.hash = Some("1".into());
            row.is_deleted = false;
            for (folder, path) in folders.into_iter().zip(paths.ordered_paths()) {
                sync.get_project(folder, path.clone(), cx);
            }
        });
        Ok(Outcome::Done)
    }

    async fn delete_project(&self, id: String, cx: &mut AsyncApp) -> Result<Outcome> {
        self.0.update(cx, |sync, cx| {
            let paths: HashSet<PathList> = sync
                .project_ids
                .iter()
                .filter(|(_, known)| **known == id)
                .map(|(paths, _)| paths.clone())
                .collect();
            let mut windows = Vec::new();
            for window in cx.windows() {
                let Some(window) = window.downcast::<MultiWorkspace>() else {
                    continue;
                };
                for group in window.read(cx)?.project_groups(cx) {
                    if group.key.host().is_none() && paths.contains(group.key.path_list()) {
                        if !group.workspaces.is_empty() {
                            return Ok(Outcome::InUse);
                        }
                        windows.push((window, group.key));
                    }
                }
            }
            for (window, key) in windows {
                window
                    .update(cx, |multi_workspace, window, cx| {
                        multi_workspace.remove_project_group(&key, window, cx)
                    })?
                    .detach_and_log_err(cx);
            }
            for projects in sync.listed.values_mut() {
                projects.retain(|project| !paths.contains(project));
            }
            sync.rows.remove(&id);
            Ok(Outcome::Done)
        })
    }

    async fn put_chat(
        &self,
        id: String,
        chat: Chat,
        expected: Option<String>,
        cx: &mut AsyncApp,
    ) -> Result<Outcome> {
        let sync = &self.0;
        anyhow::ensure!(
            chat_id(&chat.agent_id, &chat.session_id) == id,
            "a chat with the wrong id"
        );
        let existing = cx.update(|cx| metadata_of(&id, cx));
        if let Some(existing) = existing.clone() {
            if sync.read_with(cx, |sync, cx| sync.is_busy(&existing, cx)) {
                return Ok(Outcome::InUse);
            }
            let hash = match cx.update(|cx| read_chat(sync, existing, false, cx)).await {
                Ok(chat) => Some(cx.background_spawn(async move { chat.hash() }).await),
                Err(_) => None,
            };
            if hash != expected {
                return Ok(Outcome::Changed);
            }
        }
        let paths = local_paths(sync, chat.project.clone(), false, cx).await?;
        let place = chat.place;
        let hash = chat.hash();
        let metadata = ThreadMetadata {
            thread_id: existing
                .as_ref()
                .map_or(chat.thread_id, |existing| existing.thread_id),
            session_id: Some(acp::SessionId::new(chat.session_id.clone())),
            agent_id: AgentId::new(chat.agent_id.clone()),
            title: chat.title.clone().map(Into::into),
            title_override: chat.title_override.clone().map(Into::into),
            updated_at: chat.updated_at,
            created_at: chat.created_at,
            interacted_at: chat.interacted_at,
            worktree_paths: existing
                .as_ref()
                .filter(|existing| *existing.main_worktree_paths() == paths)
                .map_or_else(
                    || WorktreePaths::from_folder_paths(&paths),
                    |existing| existing.worktree_paths.clone(),
                ),
            remote_connection: None,
            archived: chat.is_archived,
        };
        let view = existing
            .as_ref()
            .and_then(|existing| sync.read_with(cx, |sync, cx| sync.view_of(existing, cx)))
            // What is on the screen then comes from the other PC, and is newer.
            .filter(|(view, _)| !cx.update(|cx| PcSync::is_shown_from_there(view, cx)));
        let write = {
            let sync = sync.clone();
            let metadata = metadata.clone();
            move |cx: &mut App| write_chat(sync, chat, metadata, cx)
        };
        log::debug!(
            "my pcs: writing {id}, which is {}",
            if view.is_some() { "open" } else { "not open" }
        );
        match view {
            Some((view, window)) => {
                let replacing = window.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.replace_content(write, window, cx))
                })?;
                replacing.await?;
            }
            None => cx.update(write).await?,
        }
        sync.update(cx, |sync, _| {
            sync.saved_here(&id);
            sync.rows.insert(
                id,
                Row {
                    hash: Some(hash),
                    place: Some(place),
                    ..Row::default()
                },
            );
        });
        Ok(Outcome::Done)
    }

    async fn delete_chat(
        &self,
        id: String,
        expected: String,
        cx: &mut AsyncApp,
    ) -> Result<Outcome> {
        let sync = &self.0;
        let Some(metadata) = cx.update(|cx| metadata_of(&id, cx)) else {
            return Ok(Outcome::Done);
        };
        // In an open chat someone may be typing.
        if sync.read_with(cx, |sync, cx| sync.view_of(&metadata, cx).is_some()) {
            return Ok(Outcome::InUse);
        }
        let chat = cx
            .update(|cx| read_chat(sync, metadata.clone(), false, cx))
            .await?;
        if chat.hash() != expected {
            return Ok(Outcome::Changed);
        }
        let deleting = cx.update(|cx| {
            ThreadMetadataStore::global(cx)
                .update(cx, |store, cx| store.delete(metadata.thread_id, cx));
            match (&metadata.session_id, &chat.content) {
                (Some(session), Content::Zed(_)) => ThreadStore::global(cx)
                    .update(cx, |store, cx| store.delete_thread(session.clone(), cx)),
                // Zed also leaves the files of other agents when it can not ask them.
                _ => Task::ready(Ok(())),
            }
        });
        deleting.await?;
        sync.update(cx, |sync, _| sync.rows.remove(&id));
        Ok(Outcome::Done)
    }
}

fn write_chat(
    sync: Entity<PcSync>,
    chat: Chat,
    metadata: ThreadMetadata,
    cx: &mut App,
) -> Task<Result<()>> {
    let folder_paths = metadata.folder_paths().clone();
    let writing = match chat.content {
        Content::Zed(threads) => {
            let threads = threads
                .into_iter()
                .map(|thread| {
                    let json = serde_json::to_vec(&thread.thread)?;
                    let content: DbThread = serde_json::from_slice(&json)
                        .context("a chat that this version can not read")?;
                    Ok((acp::SessionId::new(thread.session_id), content))
                })
                .collect::<Result<Vec<_>>>();
            match threads {
                Ok(threads) => ThreadStore::global(cx).update(cx, |store, cx| {
                    store.replace_thread_with_subagents(threads, folder_paths, cx)
                }),
                Err(error) => Task::ready(Err(error)),
            }
        }
        Content::Files(content) => {
            let sync = sync.read(cx);
            let files = sync.files.clone();
            let existing = sync
                .session_files
                .get(&(content.agent, chat.session_id.clone()))
                .cloned();
            cx.background_spawn(async move {
                let project = folder_paths
                    .ordered_paths()
                    .next()
                    .context("a chat without a project")?;
                files.write(&chat.session_id, &content, project, existing.as_ref())
            })
        }
    };
    cx.spawn(async move |cx| {
        writing.await?;
        cx.update(|cx| {
            ThreadMetadataStore::global(cx).update(cx, |store, cx| store.save(metadata, cx))
        });
        Ok(())
    })
}

impl PcSync {
    fn get_project(&mut self, folder: ProjectFolder, path: PathBuf, cx: &mut Context<Self>) {
        let key = folder.key.clone();
        if !self.getting.insert(key.clone()) {
            return;
        }
        let getting = cx.background_spawn({
            let folder = folder.clone();
            async move { get_project(&folder, &path).await }
        });
        cx.spawn(async move |this, cx| {
            let result = getting.await;
            this.update(cx, |this, cx| {
                this.getting.remove(&key);
                match result {
                    Ok(()) => {
                        this.project_problems.remove(&key);
                    }
                    Err(error) => {
                        log::warn!("my pcs: a project did not come over: {error:#}");
                        this.project_problems.insert(
                            key,
                            Problem {
                                name: folder.name.into(),
                                reason: format!("Not from Git yet: {error:#}").into(),
                            },
                        );
                    }
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }
}

impl Side for ThisPc {
    fn index(&self, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Index>> {
        let sync = self.0.clone();
        let mut cx = cx.clone();
        async move {
            let refreshing = sync.update(&mut cx, |sync, cx| {
                sync.notice_removed_projects(cx);
                refresh(cx.entity(), cx)
            });
            refreshing.await?;
            Ok(sync.read_with(&cx, |sync, _| {
                sync.rows
                    .iter()
                    .filter_map(|(id, row)| {
                        let state = if row.is_busy {
                            ItemState::Busy
                        } else if row.is_deleted {
                            ItemState::Deleted
                        } else {
                            ItemState::Present {
                                hash: row.hash.clone()?,
                            }
                        };
                        Some((id.clone(), state))
                    })
                    .collect()
            }))
        }
        .boxed_local()
    }

    fn get(&self, id: &str, cx: &mut AsyncApp) -> LocalBoxFuture<'static, Result<Item>> {
        let this = self.clone();
        let cx = cx.clone();
        let id = id.to_string();
        async move {
            if is_chat(&id) {
                let reading = cx.update(|cx| {
                    let metadata = metadata_of(&id, cx).context("this chat is gone")?;
                    anyhow::Ok(read_chat(&this.0, metadata, true, cx))
                })?;
                return Ok(Item::Chat(Box::new(reading.await?)));
            }
            let (paths, folders, this_pc) = this.0.read_with(&cx, |sync, _| {
                let paths = sync
                    .project_ids
                    .iter()
                    .find(|(_, known)| **known == id)
                    .map(|(paths, _)| paths.clone());
                (paths, sync.folders.clone(), sync.this_pc.clone())
            });
            let paths = paths.context("this project is gone")?;
            Ok(cx
                .background_spawn(async move {
                    Item::Project(
                        paths
                            .ordered_paths()
                            .map(|path| folders.describe(path, &this_pc))
                            .collect(),
                    )
                })
                .await)
        }
        .boxed_local()
    }

    fn put(
        &self,
        id: &str,
        item: Item,
        expected: Option<String>,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        let this = self.clone();
        let mut cx = cx.clone();
        let id = id.to_string();
        async move {
            match item {
                Item::Project(folders) => this.put_project(id, folders, &mut cx).await,
                Item::Chat(chat) => this.put_chat(id, *chat, expected, &mut cx).await,
            }
        }
        .boxed_local()
    }

    fn delete(
        &self,
        id: &str,
        expected: String,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<Outcome>> {
        let this = self.clone();
        let mut cx = cx.clone();
        let id = id.to_string();
        async move {
            if is_chat(&id) {
                this.delete_chat(id, expected, &mut cx).await
            } else {
                this.delete_project(id, &mut cx).await
            }
        }
        .boxed_local()
    }
}

impl Here for ThisPc {
    fn agreed(&self, cx: &mut AsyncApp) -> BTreeMap<String, String> {
        self.0.read_with(cx, |sync, _| {
            sync.rows
                .iter()
                .filter_map(|(id, row)| Some((id.clone(), row.agreed.clone()?)))
                .collect()
        })
    }

    fn agree(&self, id: &str, hash: Option<String>, cx: &mut AsyncApp) {
        self.0.update(cx, |sync, cx| {
            match hash {
                Some(hash) => sync.rows.entry(id.to_string()).or_default().agreed = Some(hash),
                None => {
                    if let Some(row) = sync.rows.get_mut(id) {
                        row.agreed = None;
                        if row.hash.is_none() {
                            sync.rows.remove(id);
                        }
                    }
                }
            }
            sync.save(cx);
        });
    }

    fn keep_copy(
        &self,
        item: Item,
        cx: &mut AsyncApp,
    ) -> LocalBoxFuture<'static, Result<(String, String)>> {
        let this = self.clone();
        let mut cx = cx.clone();
        async move {
            let Item::Chat(chat) = item else {
                bail!("only a chat can have a copy");
            };
            let this_pc = this
                .0
                .read_with(&cx, |sync, cx| sync.link.read(cx).this_pc());
            this.put_copy(chat.into_copy(this_pc.lowercase()), &mut cx)
                .await
        }
        .boxed_local()
    }

    fn known_problem(&self, id: &str, hash: Option<&str>, cx: &mut AsyncApp) -> Option<String> {
        self.0.read_with(cx, |sync, _| {
            let failed = sync.failed.get(id)?;
            (failed.as_deref() == hash).then(|| sync.problems.get(id).cloned())?
        })
    }

    fn progress(&self, left: usize, cx: &mut AsyncApp) {
        self.0.update(cx, |sync, cx| {
            sync.left = left;
            cx.notify();
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_ids_from_before_a_git_address() {
        let folder = |key: &str, old_keys: &[&str]| ProjectFolder {
            key: key.into(),
            old_keys: old_keys.iter().map(ToString::to_string).collect(),
            name: "app".into(),
            git_address: None,
            inside: String::new(),
        };
        let app = [folder("git:app", &["pc:app"])];
        assert!(is_old_project_id("project:pc:app", &app));
        assert!(!is_old_project_id("project:git:app", &app));
        assert!(!is_old_project_id("project:pc:app2", &app));
        assert!(!is_old_project_id("project:pc:app|pc:b", &app));

        let two = [folder("git:app", &["pc:app"]), folder("git:b", &["pc:b"])];
        for id in ["git:app|pc:b", "pc:app|git:b", "pc:app|pc:b"] {
            assert!(is_old_project_id(&format!("project:{id}"), &two));
        }
        assert!(!is_old_project_id("project:git:app|git:b", &two));
        assert!(!is_old_project_id("project:pc:app", &two));

        // Trying every combination of names would never end.
        let many: Vec<_> = (0..60)
            .map(|index| folder(&format!("git:{index}"), &[&format!("pc:{index}")]))
            .collect();
        let old: Vec<_> = (0..60).map(|index| format!("pc:{index}")).collect();
        assert!(is_old_project_id(
            &format!("project:{}", old.join("|")),
            &many
        ));
    }
}
