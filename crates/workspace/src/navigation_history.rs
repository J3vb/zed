use super::{ItemHandle, MAX_RECENT_SELECTIONS, Workspace, ui};
use collections::{HashMap, HashSet, hash_map};
use gpui::{Entity, EntityId};
use itertools::Itertools;
use project::{PathChange, ProjectPath, UpdatedEntriesSet, Worktree, WorktreeId, WorktreeSettings};
use settings::{Settings, SettingsLocation};
use std::path::{Path, PathBuf};
use ui::prelude::*;
use util::rel_path::RelPath;

impl Workspace {
    pub fn recently_activated_items(&self, cx: &App) -> HashMap<EntityId, usize> {
        let mut history: HashMap<EntityId, usize> = HashMap::default();

        for pane_handle in &self.panes {
            let pane = pane_handle.read(cx);

            for entry in pane.activation_history() {
                history.insert(
                    entry.entity_id,
                    history
                        .get(&entry.entity_id)
                        .cloned()
                        .unwrap_or(0)
                        .max(entry.timestamp),
                );
            }
        }

        history
    }

    pub fn recent_active_item_by_type<T: 'static>(&self, cx: &App) -> Option<Entity<T>> {
        let mut recent_item: Option<Entity<T>> = None;
        let mut recent_timestamp = 0;
        for pane_handle in &self.panes {
            let pane = pane_handle.read(cx);
            let item_map: HashMap<EntityId, &Box<dyn ItemHandle>> =
                pane.items().map(|item| (item.item_id(), item)).collect();
            for entry in pane.activation_history() {
                if entry.timestamp > recent_timestamp
                    && let Some(&item) = item_map.get(&entry.entity_id)
                    && let Some(typed_item) = item.act_as::<T>(cx)
                {
                    recent_timestamp = entry.timestamp;
                    recent_item = Some(typed_item);
                }
            }
        }
        recent_item
    }

    pub fn recent_navigation_history_iter(
        &self,
        cx: &App,
    ) -> impl Iterator<Item = (ProjectPath, Option<PathBuf>)> + use<> {
        let mut abs_paths_opened: HashMap<PathBuf, HashSet<ProjectPath>> = HashMap::default();
        let mut history: HashMap<ProjectPath, (Option<PathBuf>, usize)> = HashMap::default();

        for pane in &self.panes {
            let pane = pane.read(cx);

            pane.nav_history()
                .for_each_entry(cx, &mut |entry, (project_path, fs_path)| {
                    if let Some(fs_path) = &fs_path {
                        abs_paths_opened
                            .entry(fs_path.clone())
                            .or_default()
                            .insert(project_path.clone());
                    }
                    let timestamp = entry.timestamp;
                    match history.entry(project_path) {
                        hash_map::Entry::Occupied(mut entry) => {
                            let (_, old_timestamp) = entry.get();
                            if &timestamp > old_timestamp {
                                entry.insert((fs_path, timestamp));
                            }
                        }
                        hash_map::Entry::Vacant(entry) => {
                            entry.insert((fs_path, timestamp));
                        }
                    }
                });

            if let Some(item) = pane.active_item()
                && let Some(project_path) = item.project_path(cx)
            {
                let fs_path = self.project.read(cx).absolute_path(&project_path, cx);

                if let Some(fs_path) = &fs_path {
                    abs_paths_opened
                        .entry(fs_path.clone())
                        .or_default()
                        .insert(project_path.clone());
                }

                history.insert(project_path, (fs_path, usize::MAX));
            }
        }

        let mut recent_history = history
            .into_iter()
            .sorted_by_key(|(_, (_, order))| *order)
            .map(|(project_path, (fs_path, _))| (project_path, fs_path))
            .rev()
            .filter(move |(history_path, abs_path)| {
                let latest_project_path_opened = abs_path
                    .as_ref()
                    .and_then(|abs_path| abs_paths_opened.get(abs_path))
                    .and_then(|project_paths| {
                        project_paths
                            .iter()
                            .max_by(|b1, b2| b1.worktree_id.cmp(&b2.worktree_id))
                    });

                latest_project_path_opened.is_none_or(|path| path == history_path)
            })
            .collect::<Vec<_>>();

        let mut seen_paths = recent_history
            .iter()
            .map(|(project_path, _)| project_path.clone())
            .collect::<HashSet<_>>();
        let project = self.project.read(cx);
        for abs_path in &self.persisted_recent_navigation_history {
            let Some(project_path) = project.project_path_for_absolute_path(abs_path, cx) else {
                continue;
            };
            if seen_paths.insert(project_path.clone()) {
                recent_history.push((project_path, Some(abs_path.clone())));
            }
        }

        recent_history.retain(|(path, _)| !self.is_deleted_history_path(path, cx));
        recent_history.into_iter()
    }

    pub fn recent_navigation_history(
        &self,
        limit: Option<usize>,
        cx: &App,
    ) -> Vec<(ProjectPath, Option<PathBuf>)> {
        self.recent_navigation_history_iter(cx)
            .take(limit.unwrap_or(usize::MAX))
            .collect()
    }

    pub fn clear_navigation_history(&mut self, window: &mut Window, cx: &mut Context<Workspace>) {
        for pane in &self.panes {
            pane.update(cx, |pane, cx| pane.nav_history_mut().clear(cx));
        }
        self.persisted_recent_navigation_history.clear();
        self.last_active_project_path = None;
        self.serialize_workspace(window, cx);
    }

    pub(super) fn is_deleted_history_path(&self, path: &ProjectPath, cx: &App) -> bool {
        let project = self.project.read(cx);
        project.get_open_buffer(path, cx).is_some_and(|buffer| {
            buffer
                .read(cx)
                .file()
                .is_some_and(|file| file.disk_state().is_deleted())
        }) && project
            .worktree_for_id(path.worktree_id, cx)
            .is_some_and(|worktree| {
                Self::history_path_is_removed(worktree.read(cx), &path.path, cx)
            })
    }

    pub(super) fn history_path_is_removed(worktree: &Worktree, path: &RelPath, cx: &App) -> bool {
        let settings = WorktreeSettings::get(
            Some(SettingsLocation {
                worktree_id: worktree.id(),
                path: RelPath::empty(),
            }),
            cx,
        );
        worktree.entry_for_path(path).is_none()
            && !settings.is_path_excluded(path)
            && !path
                .ancestors()
                .skip(1)
                .find_map(|ancestor| worktree.entry_for_path(ancestor))
                .is_some_and(|entry| entry.kind.is_unloaded())
    }

    pub(super) fn remove_deleted_navigation_history(
        &mut self,
        worktree_id: WorktreeId,
        changes: &UpdatedEntriesSet,
        cx: &mut Context<Self>,
    ) {
        let project = self.project.read(cx);
        let Some(worktree) = project.worktree_for_id(worktree_id, cx) else {
            return;
        };
        let worktree = worktree.read(cx);
        let removed_paths = changes
            .iter()
            .filter(|(path, entry_id, change)| {
                *change == PathChange::Removed
                    && worktree.entry_for_id(*entry_id).is_none()
                    && Self::history_path_is_removed(worktree, path, cx)
            })
            .map(|(path, _, _)| path.clone())
            .collect::<HashSet<_>>();
        if removed_paths.is_empty() {
            return;
        }

        let (paths, absolute_paths): (HashSet<_>, HashSet<_>) =
            self.recent_navigation_history_iter(cx)
                .chain(self.persisted_recent_navigation_history.iter().filter_map(
                    |absolute_path| {
                        let path = project.project_path_for_absolute_path(absolute_path, cx)?;
                        Some((path, Some(absolute_path.clone())))
                    },
                ))
                .filter(|(path, _)| {
                    path.worktree_id == worktree_id
                        && path
                            .path
                            .ancestors()
                            .any(|ancestor| removed_paths.contains(ancestor))
                        && worktree.entry_for_path(&path.path).is_none()
                })
                .filter_map(|(path, _)| {
                    let absolute_path = project.absolute_path(&path, cx)?;
                    Some((path, absolute_path))
                })
                .unzip();

        if paths.is_empty() {
            return;
        }
        self.persisted_recent_navigation_history
            .retain(|path| !absolute_paths.contains(path));
        for pane in &self.panes {
            pane.update(cx, |pane, cx| {
                pane.remove_navigation_history_paths(&paths, cx)
            });
        }
        if self
            .last_active_project_path
            .as_ref()
            .is_some_and(|path| paths.contains(path))
        {
            self.last_active_project_path = None;
        }
        cx.notify();
    }

    pub(super) fn rename_persisted_navigation_history_paths(
        &mut self,
        old_path: &Path,
        new_path: &Path,
    ) -> bool {
        let mut changed = false;
        for path in &mut self.persisted_recent_navigation_history {
            let Ok(suffix) = path.strip_prefix(old_path) else {
                continue;
            };
            let renamed_path = new_path.join(suffix);
            if *path != renamed_path {
                *path = renamed_path;
                changed = true;
            }
        }

        if changed {
            let mut seen_paths = HashSet::default();
            self.persisted_recent_navigation_history
                .retain(|path| seen_paths.insert(path.clone()));
        }
        changed
    }

    pub(super) fn remember_navigation_history_path(
        &mut self,
        project_path: &ProjectPath,
        cx: &App,
    ) -> bool {
        if self.restoring_workspace.get() {
            return false;
        }
        let Some(absolute_path) = self.project.read(cx).absolute_path(project_path, cx) else {
            return false;
        };

        self.last_active_project_path = Some(project_path.clone());

        if self.persisted_recent_navigation_history.first() == Some(&absolute_path) {
            return false;
        }

        self.persisted_recent_navigation_history
            .retain(|path| path != &absolute_path);
        self.persisted_recent_navigation_history
            .insert(0, absolute_path);
        self.persisted_recent_navigation_history
            .truncate(MAX_RECENT_SELECTIONS);
        true
    }
}
