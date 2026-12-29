use std::path::Path;

use gpui::{App, Context, Entity, Task};
use language::{Buffer, LineEnding};
use personal_network::{Phase, Problem, Progress, Response};
use project::{Entry, File, Fs, MTime, Metadata, ProjectEntryId, ProjectPath, WorktreeSettings};
use util::rel_path::RelPath;
use uuid::Uuid;

use crate::{Conflict, PersonalProject, failed};

const MAX_DOCUMENT_BYTES: usize = 256 * 1024;
const MAX_DOCUMENTS: usize = 128;

pub(super) struct Document {
    buffer: Entity<Buffer>,
    revision: clock::Global,
    mtime: MTime,
    inode: u64,
    version: Uuid,
}

struct Opened {
    path: ProjectPath,
    entry: ProjectEntryId,
    buffer: Entity<Buffer>,
    metadata: Metadata,
    disk: Option<Vec<u8>>,
}

impl PersonalProject {
    pub(super) fn files(&self, search: &str, cx: &App) -> Result<Response, Problem> {
        if search.len() > 1024 {
            return Err(Problem::TooLarge);
        }
        let filter = search.trim().to_lowercase();
        let project = self.project.read(cx);
        let mut entries = Vec::new();
        let mut size = 0;
        for (id, _) in &self.folders {
            let tree = project.worktree_for_id(*id, cx).ok_or(Problem::Denied)?;
            let tree = tree.read(cx);
            let settings = tree.as_local().ok_or(Problem::Denied)?.settings();
            for entry in tree.files_without_symlinks(false) {
                if !shareable(entry, &settings) {
                    continue;
                }
                let relative = entry.path.as_unix_str();
                let (path, label) = if self.folders.len() == 1 {
                    (relative.to_owned(), relative.to_owned())
                } else {
                    (
                        format!("{id}/{relative}"),
                        format!("{}/{relative}", tree.root_name_str()),
                    )
                };
                if !filter.is_empty() && !label.to_lowercase().contains(&filter) {
                    continue;
                }
                size += path.len() + label.len() + 8;
                if size > 3 * 1024 * 1024 {
                    return Err(Problem::TooLarge);
                }
                entries.push((path, label));
                if entries.len() > personal_network::MAX_VISIBLE_ENTRIES {
                    return Ok(Response::Entries(entries));
                }
            }
        }
        Ok(Response::Entries(entries))
    }

    pub(super) fn document(
        &mut self,
        path: String,
        known_version: Option<Uuid>,
        cx: &mut Context<Self>,
    ) -> Task<Response> {
        let opened = self.open(&path, false, cx);
        cx.spawn(async move |host, cx| {
            let opened = match opened.await {
                Ok(opened) => opened,
                Err(problem) => return Response::Error(problem),
            };
            host.update(cx, |host, cx| {
                let version = host.document_version(&opened, false, cx)?;
                if known_version == Some(version) {
                    return Ok(Response::NotModified);
                }
                Ok(Response::Document {
                    path,
                    version: version.to_string(),
                    text: document_text(opened.buffer.read(cx))?,
                })
            })
            .unwrap_or(Err(Problem::Unavailable))
            .unwrap_or_else(Response::Error)
        })
    }

    pub(super) fn apply_edit(
        &mut self,
        id: Uuid,
        path: String,
        version: String,
        text: String,
        cx: &mut Context<Self>,
    ) -> Task<Progress> {
        if text.len() > MAX_DOCUMENT_BYTES {
            return Task::ready(failed(Problem::TooLarge));
        }
        if text.contains('\0') {
            return Task::ready(failed(Problem::Invalid));
        }
        if let Err(problem) = self.require_trust(cx) {
            return Task::ready(failed(problem));
        }
        let opened = self.open(&path, true, cx);
        cx.spawn(async move |host, cx| {
            let opened = match opened.await {
                Ok(opened) => opened,
                Err(problem) => return failed(problem),
            };
            let result = host.update(cx, |host, cx| {
                host.edit_buffer(id, path, version, text, opened, cx)
            });
            match result {
                Ok(Ok(task)) => task.await,
                Ok(Err(problem)) => failed(problem),
                Err(_) => failed(Problem::Unavailable),
            }
        })
    }

    fn edit_buffer(
        &mut self,
        id: Uuid,
        path: String,
        version: String,
        mut text: String,
        opened: Opened,
        cx: &mut Context<Self>,
    ) -> Result<Task<Progress>, Problem> {
        self.require_trust(cx)?;
        // No await between the version check and the buffer edit. Two clients
        // working from the same snapshot cannot both pass this check.
        let latest = self.document_version(&opened, true, cx)?.to_string();
        let buffer = opened.buffer.read(cx);
        let current = document_text(buffer)?;
        let dirty = buffer.is_dirty();
        let bytes = opened.disk.as_deref().ok_or(Problem::Unavailable)?;
        let (decoded, _, lossy) = buffer.encoding().decode(bytes);
        if lossy || decoded.contains('\0') {
            return Err(Problem::Invalid);
        }
        let mut disk = decoded.into_owned();
        LineEnding::normalize(&mut disk);
        // File watchers may lag behind a write, and a timestamp alone can miss changes.
        let disk_changed = buffer.saved_mtime() != Some(opened.metadata.mtime)
            || buffer.has_conflict()
            || (!dirty && current != disk);
        if latest != version || disk_changed {
            let disk = (disk_changed && current != disk).then_some(disk);
            let mut message = format!(
                "Edit conflict. The laptop kept both versions.\n\nLaptop buffer\n{current}\n\nDraft\n{text}"
            );
            if let Some(disk) = &disk {
                message.push_str("\n\nOn disk\n");
                message.push_str(disk);
            }
            self.conflicts.insert(
                id,
                Conflict {
                    path,
                    version: latest,
                    current,
                    disk,
                    draft: text,
                },
            );
            cx.notify();
            return Ok(Task::ready(Progress::new(Phase::Failed, message)));
        }
        LineEnding::normalize(&mut text);
        if current == text {
            return Ok(Task::ready(Progress::new(
                Phase::Complete,
                "The document is unchanged.",
            )));
        }
        opened.buffer.update(cx, |buffer, cx| {
            buffer.finalize_last_transaction();
            buffer.set_text(text, cx);
            buffer.finalize_last_transaction();
        });
        cx.notify();
        // Saving an already dirty buffer would publish unrelated laptop edits too.
        if dirty {
            return Ok(Task::ready(Progress::new(
                Phase::Complete,
                "Updated the unsaved buffer. Save it on the laptop.",
            )));
        }
        let save = self
            .project
            .update(cx, |project, cx| project.save_buffer(opened.buffer, cx));
        Ok(cx.spawn(async move |_, _| match save.await {
            Ok(()) => Progress::new(Phase::Complete, "Saved on the laptop."),
            Err(_) => Progress::new(
                Phase::Unknown,
                "The buffer changed but saving failed. Check the unsaved buffer on the laptop.",
            ),
        }))
    }

    fn open(
        &self,
        path: &str,
        editing: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<Opened, Problem>> {
        let path = match self.project_path(path) {
            Ok(path) => path,
            Err(problem) => return Task::ready(Err(problem)),
        };
        let entry = match self.entry(&path, editing, cx) {
            Ok(entry) => entry,
            Err(problem) => return Task::ready(Err(problem)),
        };
        let project = self.project.clone();
        let fs = project.read(cx).fs().clone();
        let Some(absolute) = project.read(cx).absolute_path(&path, cx) else {
            return Task::ready(Err(Problem::Denied));
        };
        cx.spawn(async move |host, cx| {
            inspect(&*fs, &absolute).await?;
            let buffer = host
                .update(cx, |host, cx| {
                    if host.entry(&path, editing, cx)? != entry {
                        return Err(Problem::Invalid);
                    }
                    Ok(project.update(cx, |project, cx| project.open_buffer(path.clone(), cx)))
                })
                .map_err(|_| Problem::Unavailable)??
                .await
                .map_err(|_| Problem::Unavailable)?;
            let disk = if editing {
                inspect(&*fs, &absolute).await?;
                let bytes = fs
                    .load_bytes(&absolute)
                    .await
                    .map_err(|_| Problem::Unavailable)?;
                if bytes.len() > MAX_DOCUMENT_BYTES {
                    return Err(Problem::TooLarge);
                }
                Some(bytes)
            } else {
                None
            };
            let metadata = inspect(&*fs, &absolute).await?;
            Ok(Opened {
                path,
                entry,
                buffer,
                metadata,
                disk,
            })
        })
    }

    fn project_path(&self, path: &str) -> Result<ProjectPath, Problem> {
        let (worktree_id, relative) = if let [(id, _)] = self.folders.as_slice() {
            (*id, path)
        } else {
            let (prefix, relative) = path.split_once('/').ok_or(Problem::Invalid)?;
            let (id, _) = self
                .folders
                .iter()
                .find(|(id, _)| id.to_string() == prefix)
                .ok_or(Problem::Denied)?;
            (*id, relative)
        };
        if !valid_path(relative) {
            return Err(Problem::Invalid);
        }
        let path = RelPath::from_unix_str(relative)
            .map_err(|_| Problem::Invalid)?
            .into();
        Ok(ProjectPath { worktree_id, path })
    }

    fn entry(
        &self,
        path: &ProjectPath,
        editing: bool,
        cx: &App,
    ) -> Result<ProjectEntryId, Problem> {
        self.check_project(cx)?;
        let tree = self
            .project
            .read(cx)
            .worktree_for_id(path.worktree_id, cx)
            .ok_or(Problem::Denied)?;
        let tree = tree.read(cx);
        let settings = tree.as_local().ok_or(Problem::Denied)?.settings();
        let entry = tree.entry_for_path(&path.path).ok_or(Problem::Denied)?;
        if entry.path != path.path
            || !shareable(entry, &settings)
            || editing && settings.is_path_read_only(&path.path)
            || tree.path_has_symlink(&path.path)
        {
            return Err(Problem::Denied);
        }
        Ok(entry.id)
    }

    fn document_version(
        &mut self,
        opened: &Opened,
        editing: bool,
        cx: &App,
    ) -> Result<Uuid, Problem> {
        let path = &opened.path;
        let buffer = opened.buffer.read(cx);
        let file = File::from_dyn(buffer.file()).ok_or(Problem::Denied)?;
        if self.entry(path, editing, cx)? != opened.entry
            || !file.is_local
            || file.is_private
            || file.worktree_id(cx) != path.worktree_id
            || file.path != path.path
            || file.project_entry_id() != Some(opened.entry)
            || !file.disk_state.exists()
            || editing && (!buffer.capability().editable() || !opened.metadata.is_writable)
        {
            return Err(Problem::Denied);
        }
        if buffer.len() > MAX_DOCUMENT_BYTES {
            return Err(Problem::TooLarge);
        }
        let revision = buffer.version();
        if let Some(document) = self.documents.get(path)
            && document.buffer == opened.buffer
            && document.revision == revision
            && document.mtime == opened.metadata.mtime
            && document.inode == opened.metadata.inode
        {
            return Ok(document.version);
        }
        if self.documents.len() >= MAX_DOCUMENTS && !self.documents.contains_key(path) {
            let key = self
                .documents
                .iter()
                .find_map(|(path, document)| {
                    (!document.buffer.read(cx).is_dirty()).then(|| path.clone())
                })
                .ok_or(Problem::TooLarge)?;
            self.documents.remove(&key);
        }
        let version = Uuid::new_v4();
        self.documents.insert(
            path.clone(),
            Document {
                buffer: opened.buffer.clone(),
                revision,
                mtime: opened.metadata.mtime,
                inode: opened.metadata.inode,
                version,
            },
        );
        Ok(version)
    }
}

fn document_text(buffer: &Buffer) -> Result<String, Problem> {
    let text = buffer.text();
    if text.contains('\0') {
        return Err(Problem::Invalid);
    }
    Ok(text)
}

fn valid_path(path: &str) -> bool {
    !path.contains(['\\', ':'])
        && !path.chars().any(char::is_control)
        && path
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(['.', ' ']))
}

fn shareable(entry: &Entry, settings: &WorktreeSettings) -> bool {
    entry.is_file()
        && entry.is_created()
        && !entry.is_private
        && !entry.is_hidden
        && !entry.is_ignored
        && !entry.is_fifo
        && !entry.is_external
        && entry.canonical_path.is_none()
        && valid_path(entry.path.as_unix_str())
        && !settings.is_path_private(&entry.path)
        && !settings.is_path_excluded(&entry.path)
        && !settings.is_path_hidden(&entry.path)
}

async fn inspect(fs: &dyn Fs, path: &Path) -> Result<Metadata, Problem> {
    let canonical = fs
        .canonicalize(path)
        .await
        .map_err(|_| Problem::Unavailable)?;
    if canonical != path || !fs.is_file(path).await {
        return Err(Problem::Denied);
    }
    let metadata = fs
        .metadata(path)
        .await
        .map_err(|_| Problem::Unavailable)?
        .ok_or(Problem::Unavailable)?;
    if metadata.is_symlink || metadata.is_dir || metadata.is_fifo {
        return Err(Problem::Denied);
    }
    if metadata.len > MAX_DOCUMENT_BYTES as u64 {
        return Err(Problem::TooLarge);
    }
    Ok(metadata)
}
