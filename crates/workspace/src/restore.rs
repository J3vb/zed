use super::{
    ItemHandle, ItemId, PaneGroup, SerializableItemRegistry, SerializedWorkspace, Workspace, ui,
};
use anyhow::Result;
use collections::HashMap;
use gpui::{Context, Task};
use project::ProjectPath;
use ui::Window;
use util::{ResultExt, TryFutureExt};

impl Workspace {
    pub(crate) fn load_workspace(
        serialized_workspace: SerializedWorkspace,
        paths_to_open: Vec<Option<ProjectPath>>,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Task<Result<Vec<Option<Box<dyn ItemHandle>>>>> {
        cx.spawn_in(window, async move |workspace, cx| {
            let recent_navigation_history = serialized_workspace.recent_navigation_history.clone();
            workspace.update(cx, |workspace, _| {
                workspace.persisted_recent_navigation_history = recent_navigation_history;
                workspace.restoring_workspace.set(true);
            })?;
            let project = workspace.read_with(cx, |workspace, _| workspace.project().clone())?;

            let mut center_group = None;
            let mut center_items = None;

            // Traverse the splits tree and add to things
            if let Some((group, active_pane, items)) = serialized_workspace
                .center_group
                .deserialize(&project, serialized_workspace.id, workspace.clone(), cx)
                .await
            {
                center_items = Some(items);
                center_group = Some((group, active_pane))
            }

            let mut items_by_project_path = HashMap::default();
            let mut item_ids_by_kind = HashMap::default();
            let mut all_deserialized_items = Vec::default();
            cx.update(|_, cx| {
                for item in center_items.unwrap_or_default().into_iter().flatten() {
                    if let Some(serializable_item_handle) = item.to_serializable_item_handle(cx) {
                        item_ids_by_kind
                            .entry(serializable_item_handle.serialized_item_kind())
                            .or_insert(Vec::new())
                            .push(item.item_id().as_u64() as ItemId);
                    }

                    if let Some(project_path) = item.project_path(cx) {
                        items_by_project_path.insert(project_path, item.clone());
                    }
                    all_deserialized_items.push(item);
                }
            })?;

            let opened_items = paths_to_open
                .into_iter()
                .map(|path_to_open| {
                    path_to_open
                        .and_then(|path_to_open| items_by_project_path.remove(&path_to_open))
                })
                .collect::<Vec<_>>();

            // Remove old panes from workspace panes list
            workspace.update_in(cx, |workspace, window, cx| {
                if let Some((center_group, active_pane)) = center_group {
                    let item_in_use = workspace.active_item(cx);
                    let panes_used_while_restoring = if workspace.restoring_from.borrow().is_some()
                    {
                        workspace
                            .center
                            .panes()
                            .into_iter()
                            .cloned()
                            .collect::<Vec<_>>()
                    } else {
                        Vec::new()
                    };
                    let mut items_opened_while_restoring = Vec::new();
                    for pane in panes_used_while_restoring {
                        let items = pane
                            .read(cx)
                            .items()
                            .map(|item| item.boxed_clone())
                            .collect::<Vec<_>>();
                        pane.update(cx, |pane, cx| {
                            for item in &items {
                                pane.remove_item(item.item_id(), false, false, window, cx);
                            }
                        });
                        items_opened_while_restoring.extend(items);
                    }
                    workspace.remove_panes(workspace.center.root.clone(), window, cx);

                    // Swap workspace center group
                    workspace.center = PaneGroup::with_root(center_group);

                    if let Some(active_pane) = active_pane {
                        workspace.set_active_pane(&active_pane, window, cx);
                        cx.focus_self(window);
                    } else {
                        workspace.set_active_pane(&workspace.center.first_pane(), window, cx);
                    }

                    let restored_pane = workspace.active_pane.clone();
                    let mut kept_item_in_use = None;
                    for item in items_opened_while_restoring {
                        let was_in_use = item_in_use
                            .as_ref()
                            .is_some_and(|item_in_use| item_in_use.item_id() == item.item_id());
                        let restored_item = item.project_path(cx).and_then(|project_path| {
                            workspace.panes.iter().find_map(|pane| {
                                pane.read(cx).item_for_path(project_path.clone(), cx)
                            })
                        });
                        let kept_item = match restored_item {
                            Some(restored_item) => restored_item,
                            None => {
                                if let Some(serializable_item) =
                                    item.to_serializable_item_handle(cx)
                                    && let Some(item_ids) = item_ids_by_kind
                                        .get_mut(&serializable_item.serialized_item_kind())
                                {
                                    item_ids.push(item.item_id().as_u64() as ItemId);
                                }
                                restored_pane.update(cx, |pane, cx| {
                                    let end = pane.items_len();
                                    pane.add_item_inner(
                                        item.boxed_clone(),
                                        false,
                                        false,
                                        false,
                                        Some(end),
                                        window,
                                        cx,
                                    );
                                });
                                item
                            }
                        };
                        if was_in_use {
                            kept_item_in_use = Some(kept_item);
                        }
                    }
                    if let Some(item) = kept_item_in_use {
                        workspace.activate_item(item.as_ref(), true, true, window, cx);
                    }
                }

                let docks = serialized_workspace.docks;

                for (dock, serialized_dock) in [
                    (&mut workspace.right_dock, docks.right),
                    (&mut workspace.left_dock, docks.left),
                    (&mut workspace.bottom_dock, docks.bottom),
                ]
                .iter_mut()
                {
                    dock.update(cx, |dock, cx| {
                        dock.restore_serialized_state(serialized_dock.clone(), window, cx);
                    });
                }

                workspace.restoring_workspace.set(false);
                cx.notify();
            })?;

            project
                .update(cx, |project, cx| {
                    project.bookmark_store().update(cx, |bookmark_store, cx| {
                        bookmark_store.load_serialized_bookmarks(serialized_workspace.bookmarks, cx)
                    })
                })
                .await
                .log_err();

            project
                .update(cx, |project, cx| {
                    project
                        .breakpoint_store()
                        .update(cx, |breakpoint_store, cx| {
                            breakpoint_store
                                .with_serialized_breakpoints(serialized_workspace.breakpoints, cx)
                        })
                })
                .await
                .log_err();
            workspace.update(cx, |workspace, _| {
                workspace.restoring_from.borrow_mut().take();
            })?;

            // Clean up all the items that have _not_ been loaded. Our ItemIds aren't stable. That means
            // after loading the items, we might have different items and in order to avoid
            // the database filling up, we delete items that haven't been loaded now.
            //
            // The items that have been loaded, have been saved after they've been added to the workspace.
            let clean_up_tasks = workspace.update_in(cx, |_, window, cx| {
                item_ids_by_kind
                    .into_iter()
                    .map(|(item_kind, loaded_items)| {
                        SerializableItemRegistry::cleanup(
                            item_kind,
                            serialized_workspace.id,
                            loaded_items,
                            window,
                            cx,
                        )
                        .log_err()
                    })
                    .collect::<Vec<_>>()
            })?;

            futures::future::join_all(clean_up_tasks).await;

            workspace
                .update_in(cx, |workspace, window, cx| {
                    // Serialize ourself to make sure our timestamps and any pane / item changes are replicated
                    workspace.serialize_workspace_internal(window, cx).detach();

                    // Ensure that we mark the window as edited if we did load dirty items
                    workspace.update_window_edited(window, cx);
                })
                .ok();

            Ok(opened_items)
        })
    }
}
