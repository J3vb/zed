use super::*;

impl MultiWorkspace {
    pub fn project_group_key_for_workspace(
        &self,
        workspace: &Entity<Workspace>,
        cx: &App,
    ) -> ProjectGroupKey {
        workspace.read(cx).project_group_key(cx)
    }

    pub fn restore_project_groups(
        &mut self,
        groups: Vec<SerializedProjectGroupState>,
        _cx: &mut Context<Self>,
    ) {
        let mut restored: Vec<ProjectGroupState> = Vec::new();
        for SerializedProjectGroupState { key, expanded } in groups {
            if key.path_list().paths().is_empty() {
                continue;
            }
            if restored.iter().any(|group| group.key == key) {
                continue;
            }
            restored.push(ProjectGroupState { key, expanded });
        }
        for existing in std::mem::take(&mut self.project_groups) {
            if !restored.iter().any(|group| group.key == existing.key) {
                restored.push(existing);
            }
        }
        self.project_groups = restored;
    }

    pub fn replace_project_group(
        &mut self,
        old_key: &ProjectGroupKey,
        new_keys: Vec<ProjectGroupKey>,
        cx: &mut Context<Self>,
    ) {
        let Some(mut index) = self
            .project_groups
            .iter()
            .position(|group| group.key == *old_key)
        else {
            return;
        };
        let ProjectGroupState { expanded, .. } = self.project_groups.remove(index);
        for key in new_keys {
            if self.project_groups.iter().all(|group| group.key != key) {
                self.project_groups
                    .insert(index, ProjectGroupState { key, expanded });
                index += 1;
            }
        }
        self.serialize(cx);
        cx.notify();
    }

    pub fn project_group_keys(&self) -> Vec<ProjectGroupKey> {
        self.project_groups
            .iter()
            .map(|group| group.key.clone())
            .collect()
    }

    pub fn project_groups(&self, cx: &App) -> Vec<ProjectGroup> {
        self.project_groups
            .iter()
            .map(|group| ProjectGroup {
                key: group.key.clone(),
                workspaces: self
                    .workspaces_for_project_group(&group.key, cx)
                    .cloned()
                    .collect(),
                expanded: group.expanded,
            })
            .collect()
    }

    pub fn last_active_workspace_for_group(
        &self,
        key: &ProjectGroupKey,
        cx: &App,
    ) -> Option<Entity<Workspace>> {
        self.held
            .iter()
            .filter(|held| held.workspace.read(cx).project_group_key(cx) == *key)
            .filter_map(|held| Some((held.activated_at?, &held.workspace)))
            .max_by_key(|(activated_at, _)| *activated_at)
            .map(|(_, workspace)| workspace.clone())
    }

    pub fn group_state_by_key(&self, key: &ProjectGroupKey) -> Option<&ProjectGroupState> {
        self.project_groups.iter().find(|group| group.key == *key)
    }

    pub fn group_state_by_key_mut(
        &mut self,
        key: &ProjectGroupKey,
    ) -> Option<&mut ProjectGroupState> {
        self.project_groups
            .iter_mut()
            .find(|group| group.key == *key)
    }

    pub fn set_all_groups_expanded(&mut self, expanded: bool) {
        for group in &mut self.project_groups {
            group.expanded = expanded;
        }
    }

    pub fn move_project_group_up(&mut self, key: &ProjectGroupKey, cx: &mut Context<Self>) -> bool {
        let Some(index) = self
            .project_groups
            .iter()
            .position(|group| group.key == *key)
        else {
            return false;
        };
        if index == 0 {
            return false;
        }
        self.project_groups.swap(index - 1, index);
        cx.emit(MultiWorkspaceEvent::ProjectGroupsChanged);
        self.serialize(cx);
        cx.notify();
        true
    }

    pub fn move_project_group_down(
        &mut self,
        key: &ProjectGroupKey,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .project_groups
            .iter()
            .position(|group| group.key == *key)
        else {
            return false;
        };
        if index + 1 >= self.project_groups.len() {
            return false;
        }
        self.project_groups.swap(index, index + 1);
        cx.emit(MultiWorkspaceEvent::ProjectGroupsChanged);
        self.serialize(cx);
        cx.notify();
        true
    }

    pub fn workspaces_for_project_group<'a>(
        &'a self,
        key: &'a ProjectGroupKey,
        cx: &'a App,
    ) -> impl Iterator<Item = &'a Entity<Workspace>> {
        self.held
            .iter()
            .filter(|held| held.pinned)
            .map(|held| &held.workspace)
            .filter(move |workspace| workspace.read(cx).project_group_key(cx) == *key)
    }

    pub fn remove_project_group(
        &mut self,
        group_key: &ProjectGroupKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<bool>> {
        // The active workspace can remain unpinned while the sidebar is
        // closed. Pin it first: this puts it in the removal set below, and
        // stops `activate` from pinning it while switching to the
        // replacement, which would recreate the project group row this
        // function just deleted.
        let active_workspace = self.workspace().clone();
        if active_workspace.read(cx).project_group_key(cx) == *group_key
            && !self.is_workspace_retained(&active_workspace)
        {
            let index = self.hold(active_workspace, window, cx);
            self.pin(index, group_key.clone(), cx);
        }

        let workspaces = self
            .workspaces_for_project_group(group_key, cx)
            .cloned()
            .collect::<Vec<_>>();
        if workspaces.is_empty() {
            let previous_group_count = self.project_groups.len();
            self.project_groups.retain(|group| group.key != *group_key);
            if self.project_groups.len() != previous_group_count {
                cx.emit(MultiWorkspaceEvent::ProjectGroupsChanged);
                self.serialize(cx);
                cx.notify();
                return Task::ready(Ok(true));
            }
            return Task::ready(Ok(false));
        }

        self.remove(workspaces, RemovalIntent::CloseProject, window, cx)
    }

    /// Returns the nearest retained workspace outside the project group at
    /// `group_index`.
    ///
    /// Searches project groups by increasing distance, preferring the following
    /// group over the preceding group at equal distances. Within each group,
    /// prefers its last active workspace before falling back to any retained
    /// workspace. Workspaces in `excluded_workspaces` are ignored by both
    /// lookups.
    ///
    /// The `group_index` must identify a project group that is still present in
    /// [`Self::project_groups`].
    /// The keys of the other project groups, nearest first, preferring the
    /// following group over the preceding group at equal distances. Without an
    /// index, every group key in display order.
    pub(super) fn neighbor_group_keys(&self, group_index: Option<usize>) -> Vec<ProjectGroupKey> {
        let Some(index) = group_index else {
            return self
                .project_groups
                .iter()
                .map(|group| group.key.clone())
                .collect();
        };

        (1..self.project_groups.len())
            .flat_map(|distance| [index.checked_add(distance), index.checked_sub(distance)])
            .flatten()
            .filter_map(|index| self.project_groups.get(index))
            .map(|group| group.key.clone())
            .collect()
    }

    #[cfg(test)]
    pub(in super::super) fn nearest_retained_workspace(
        &self,
        group_index: usize,
        excluded_workspaces: &[Entity<Workspace>],
        cx: &App,
    ) -> Option<Entity<Workspace>> {
        self.neighbor_group_keys(Some(group_index))
            .into_iter()
            .find_map(|key| self.live_member_for_group(&key, excluded_workspaces, cx))
    }

    /// Goes through sqlite: serialize -> close -> open new window
    /// This avoids issues with pending tasks having the wrong window
    pub fn open_project_group_in_new_window(
        &mut self,
        key: &ProjectGroupKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let paths: Vec<PathBuf> = key.path_list().ordered_paths().cloned().collect();
        if paths.is_empty() {
            return Task::ready(Ok(()));
        }

        let app_state = self.workspace().read(cx).app_state().clone();

        let workspaces: Vec<_> = self
            .workspaces_for_project_group(key, cx)
            .cloned()
            .collect();
        let mut serialization_tasks = Vec::new();
        for workspace in &workspaces {
            serialization_tasks.push(workspace.update(cx, |workspace, inner_cx| {
                workspace.flush_serialization(window, inner_cx)
            }));
        }

        let remove_task = self.remove_project_group(key, window, cx);

        cx.spawn(async move |_this, cx| {
            futures::future::join_all(serialization_tasks).await;

            let removed = remove_task.await?;
            if !removed {
                return Ok(());
            }

            cx.update(|cx| {
                Workspace::new_local(paths, app_state, None, None, None, OpenMode::NewWindow, cx)
            })
            .await?;

            Ok(())
        })
    }
}
