use super::*;

impl Workspace {
    pub fn database_id(&self) -> Option<WorkspaceId> {
        self.database_id
    }

    #[cfg(any(test, feature = "test-support"))]
    pub(crate) fn set_database_id(&mut self, id: WorkspaceId) {
        self.database_id = Some(id);
    }

    pub fn session_id(&self) -> Option<String> {
        self.session_id.clone()
    }

    pub(super) fn save_window_bounds(&self, window: &mut Window, cx: &mut App) -> Task<()> {
        let Some(display) = window.display(cx) else {
            return Task::ready(());
        };
        let Ok(display_uuid) = display.uuid() else {
            return Task::ready(());
        };

        let window_bounds = window.inner_window_bounds();
        let database_id = self.database_id;
        let has_paths = !self.root_paths(cx).is_empty();
        let db = WorkspaceDb::global(cx);
        let kvp = db::kvp::KeyValueStore::global(cx);
        let native_window_state = if database_id.is_some() {
            window.native_window_state()
        } else {
            None
        };

        cx.background_executor().spawn(async move {
            if !has_paths {
                persistence::write_default_window_bounds(&kvp, window_bounds, display_uuid)
                    .await
                    .log_err();
            }
            if let Some(database_id) = database_id {
                db.set_window_open_status(
                    database_id,
                    SerializedWindowBounds(window_bounds),
                    display_uuid,
                    native_window_state,
                )
                .await
                .log_err();
            } else {
                persistence::write_default_window_bounds(&kvp, window_bounds, display_uuid)
                    .await
                    .log_err();
            }
        })
    }

    /// Bypass the serialization throttles and write workspace and item state
    /// to the DB immediately. Returns a task the caller can await to ensure the
    /// writes complete before the process exits.
    pub fn flush_serialization(&mut self, window: &mut Window, cx: &mut App) -> Task<()> {
        self._schedule_serialize_workspace.take();
        self._serialize_workspace_task.take();
        self.bounds_save_task_queued.take();

        let serializable_items = self
            .panes
            .iter()
            .flat_map(|pane| pane.read(cx).items())
            .filter_map(|item| item.to_serializable_item_handle(cx))
            .fold(HashMap::default(), |mut items, item| {
                items.entry(item.item_id()).or_insert(item);
                items
            });
        let item_tasks = serializable_items
            .into_values()
            .filter_map(|item| {
                let item_id = item.item_id();
                let task = item.serialize(self, false, cx)?;
                Some(async move {
                    task.await
                        .with_context(|| format!("flushing serialization of item {item_id:?}"))
                })
            })
            .collect::<Vec<_>>();
        let bounds_task = self.save_window_bounds(window, cx);
        let serialize_task = self.serialize_workspace_internal(window, cx);
        cx.background_spawn(async move {
            bounds_task.await;
            serialize_task.await;
            for result in futures::future::join_all(item_tasks).await {
                result.log_err();
            }
        })
    }

    pub fn root_paths(&self, cx: &App) -> Vec<Arc<Path>> {
        let project = self.project().read(cx);
        project
            .visible_worktrees(cx)
            .map(|worktree| worktree.read(cx).abs_path())
            .collect::<Vec<_>>()
    }

    #[cfg(target_os = "windows")]
    pub(super) fn notify_wsl_path(
        &mut self,
        wsl_path: util::paths::WslPath,
        cx: &mut Context<Self>,
    ) {
        struct OpenInWsl;
        let util::paths::WslPath { distro, path } = wsl_path;
        self.show_notification(NotificationId::unique::<OpenInWsl>(), cx, move |cx| {
            let display_path = util::markdown::MarkdownInlineCode(&path.to_string_lossy());
            let msg = format!("{display_path} is inside a WSL filesystem, some features may not work unless you open it with WSL remote");
            cx.new(move |cx| {
                MessageNotification::new(msg, cx)
                    .primary_message("Open in WSL")
                    .primary_icon(IconName::FolderOpen)
                    .primary_on_click(move |window, cx| {
                        window.dispatch_action(Box::new(remote::OpenWslPath {
                            distro: remote::WslConnectionOptions {
                                distro_name: distro.clone(),
                                user: None,
                            },
                            paths: vec![path.clone().into()],
                        }), cx)
                    })
            })
        });
    }

    pub(super) fn remove_from_session(&mut self, window: &mut Window, cx: &mut App) -> Task<()> {
        self.session_id.take();
        self.serialize_workspace_internal(window, cx)
    }

    pub(super) fn serialize_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self._schedule_serialize_workspace.is_none() {
            self._schedule_serialize_workspace =
                Some(cx.spawn_in(window, async move |this, cx| {
                    cx.background_executor()
                        .timer(SERIALIZATION_THROTTLE_TIME)
                        .await;
                    this.update_in(cx, |this, window, cx| {
                        this._serialize_workspace_task =
                            Some(this.serialize_workspace_internal(window, cx));
                        this._schedule_serialize_workspace.take();
                    })
                    .log_err();
                }));
        }
    }

    pub(super) fn serialize_workspace_internal(
        &self,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<()> {
        let Some(database_id) = self.database_id() else {
            return Task::ready(());
        };
        fn build_serialized_pane_group(
            pane_group: &Member,
            window: &mut Window,
            cx: &mut App,
        ) -> SerializedPaneGroup {
            match pane_group {
                Member::Axis(PaneAxis {
                    axis,
                    members,
                    flexes,
                    bounding_boxes: _,
                }) => SerializedPaneGroup::Group {
                    axis: SerializedAxis(*axis),
                    children: members
                        .iter()
                        .map(|member| build_serialized_pane_group(member, window, cx))
                        .collect::<Vec<_>>(),
                    flexes: Some(flexes.lock().clone()),
                },
                Member::Pane(pane_handle) => {
                    SerializedPaneGroup::Pane(serialize_pane_handle(pane_handle, window, cx))
                }
            }
        }

        fn build_serialized_docks(
            this: &Workspace,
            window: &mut Window,
            cx: &mut App,
        ) -> DockStructure {
            this.capture_dock_state(window, cx)
        }

        match self.workspace_location(cx) {
            WorkspaceLocation::Location(location, paths) => {
                let mut bookmarks = self.project.update(cx, |project, cx| {
                    project
                        .bookmark_store()
                        .read(cx)
                        .all_serialized_bookmarks(cx)
                });

                let mut breakpoints = self.project.update(cx, |project, cx| {
                    project
                        .breakpoint_store()
                        .read(cx)
                        .all_source_breakpoints(cx)
                });
                let user_toolchains = self
                    .project
                    .read(cx)
                    .user_toolchains(cx)
                    .unwrap_or_default();

                let mut center_group = build_serialized_pane_group(&self.center.root, window, cx);
                let mut docks = build_serialized_docks(self, window, cx);
                if let Some(restoring_from) = self.restoring_from.borrow().clone() {
                    if self.restoring_workspace.get() {
                        center_group = restoring_from
                            .center_group
                            .with_panes_opened_while_restoring(center_group);
                        docks = restoring_from.docks;
                        add_saved_rows(&mut bookmarks, restoring_from.bookmarks, |bookmark| {
                            bookmark.row
                        });
                    }
                    add_saved_rows(&mut breakpoints, restoring_from.breakpoints, |breakpoint| {
                        breakpoint.row
                    });
                }
                let default_docks = (paths.is_empty()
                    && location == SerializedWorkspaceLocation::Local)
                    .then(|| docks.clone());
                let window_bounds = Some(SerializedWindowBounds(window.window_bounds()));
                let identity_paths_hint = self.project_group_key(cx).path_list().clone();
                let recent_navigation_history = self.persisted_recent_navigation_history.clone();
                let path_style = self.path_style(cx);

                let serialized_workspace = SerializedWorkspace {
                    id: database_id,
                    location,
                    paths,
                    identity_paths: Some(identity_paths_hint),
                    center_group,
                    window_bounds,
                    display: Default::default(),
                    docks,
                    centered_layout: self.centered_layout,
                    session_id: self.session_id.clone(),
                    bookmarks,
                    breakpoints,
                    window_id: Some(window.window_handle().window_id().as_u64()),
                    user_toolchains,
                    recent_navigation_history,
                    path_style,
                };

                let db = WorkspaceDb::global(cx);
                let kvp = db::kvp::KeyValueStore::global(cx);
                cx.background_spawn(async move {
                    if let Some(docks) = default_docks {
                        persistence::write_default_dock_state(&kvp, docks)
                            .await
                            .log_err();
                    }
                    db.save_workspace(serialized_workspace).await;
                })
            }
            WorkspaceLocation::None => {
                // Save dock state for empty non-local workspaces
                let docks = build_serialized_docks(self, window, cx);
                let kvp = db::kvp::KeyValueStore::global(cx);
                cx.background_spawn(async move {
                    persistence::write_default_dock_state(&kvp, docks)
                        .await
                        .log_err();
                })
            }
        }
    }

    pub(super) fn workspace_location(&self, cx: &App) -> WorkspaceLocation {
        let paths = PathList::new(&self.root_paths(cx));
        if let Some(connection) = self.project.read(cx).remote_connection_options(cx).cloned() {
            WorkspaceLocation::Location(SerializedWorkspaceLocation::Remote(connection), paths)
        } else if self.project.read(cx).is_local() {
            WorkspaceLocation::Location(SerializedWorkspaceLocation::Local, paths)
        } else {
            WorkspaceLocation::None
        }
    }

    pub(super) fn update_history(&self, cx: &mut App) {
        let Some(id) = self.database_id() else {
            return;
        };
        if !self.project.read(cx).is_local() {
            return;
        }
        if let Some(manager) = HistoryManager::global(cx) {
            let paths = PathList::new(&self.root_paths(cx));
            manager.update(cx, |this, cx| {
                this.update_history(id, HistoryManagerEntry::new(id, &paths), cx);
            });
        }
    }

    pub(super) async fn serialize_items(
        this: &WeakEntity<Self>,
        items_rx: UnboundedReceiver<Box<dyn SerializableItemHandle>>,
        cx: &mut AsyncWindowContext,
    ) -> Result<()> {
        const CHUNK_SIZE: usize = 200;

        let mut serializable_items = items_rx.ready_chunks(CHUNK_SIZE);

        while let Some(items_received) = serializable_items.next().await {
            let unique_items =
                items_received
                    .into_iter()
                    .fold(HashMap::default(), |mut acc, item| {
                        acc.entry(item.item_id()).or_insert(item);
                        acc
                    });

            // We use into_iter() here so that the references to the items are moved into
            // the tasks and not kept alive while we're sleeping.
            for (_, item) in unique_items.into_iter() {
                if let Ok(Some(task)) =
                    this.update(cx, |workspace, cx| item.serialize(workspace, false, cx))
                {
                    cx.background_spawn(async move { task.await.log_err() })
                        .detach();
                }
            }

            cx.background_executor()
                .timer(SERIALIZATION_THROTTLE_TIME)
                .await;
        }

        Ok(())
    }

    pub(crate) fn enqueue_item_serialization(
        &mut self,
        item: Box<dyn SerializableItemHandle>,
    ) -> Result<()> {
        self.serializable_items_tx
            .unbounded_send(item)
            .map_err(|err| anyhow!("failed to send serializable item over channel: {err}"))
    }
}

pub(super) fn serialize_pane_handle(
    pane_handle: &Entity<Pane>,
    window: &mut Window,
    cx: &mut App,
) -> SerializedPane {
    let (items, active, pinned_count) = {
        let pane = pane_handle.read(cx);
        let active_item_id = pane.active_item().map(|item| item.item_id());
        // Pinned tabs are the leading tabs of a pane, so the pinned count has to
        // shrink along with every pinned item that is dropped here. Otherwise a
        // tab that was not pinned would take the dropped item's slot and come
        // back pinned on the next restore.
        let pinned_region = 0..pane.pinned_count();
        let mut pinned_count = pane.pinned_count();
        let items = pane
            .items()
            .enumerate()
            .filter_map(|(index, handle)| {
                let Some(handle) = handle.to_serializable_item_handle(cx) else {
                    if pinned_region.contains(&index) {
                        pinned_count -= 1;
                    }
                    return None;
                };

                Some(SerializedItem {
                    kind: Arc::from(handle.serialized_item_kind()),
                    item_id: handle.item_id().as_u64(),
                    active: Some(handle.item_id()) == active_item_id,
                    preview: pane.is_active_preview_item(handle.item_id()),
                })
            })
            .collect::<Vec<_>>();

        (items, pane.has_focus(window, cx), pinned_count)
    };

    SerializedPane::new(items, active, pinned_count)
}
