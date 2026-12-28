use super::{
    AppState, ItemHandle, MultiWorkspace, OpenMode, OpenVisible, PendingWorkspaceItems,
    SerializedWorkspaceLocation, Workspace, WorkspaceDb, WorkspaceId, WorkspaceOpenTarget,
    find_existing_workspace, notify_if_database_failed, open_workspace_window, persistence,
    preferred_workspace_target, ui, window_bounds_env_override, workspace_windows_for_location,
};
use agent_settings::AgentSettings;
use anyhow::Context as _;
use collections::HashMap;
use gpui::{App, AppContext, Context, Entity, Task, WindowBounds, WindowHandle};
use project::{Project, ProjectHost};
use settings::Settings;
use std::path::PathBuf;
use std::sync::Arc;
use ui::Window;
use util::ResultExt;

/// Controls whether to reuse an existing workspace whose worktrees contain the
/// given paths, and how broadly to match.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceMatching {
    /// Always open a new workspace. No matching against existing worktrees.
    None,
    /// Match paths against existing worktree roots and files within them.
    #[default]
    MatchExact,
    /// Match files and directories inside existing worktrees, excluding the
    /// worktree roots themselves.
    MatchSubpaths,
    /// Match paths against existing worktrees including subdirectories, and
    /// fall back to a workspace on the requested host if none match, preferring
    /// the focused window and its active workspace.
    MatchSubdirectory,
}

#[derive(Clone)]
pub struct OpenOptions {
    pub visible: Option<OpenVisible>,
    pub focus: Option<bool>,
    pub workspace_matching: WorkspaceMatching,
    /// Whether to add unmatched directories to the existing window's sidebar
    /// rather than opening a new window. Defaults to true, matching the default
    /// `cli_default_open_behavior` setting.
    pub add_dirs_to_sidebar: bool,
    pub wait: bool,
    pub requesting_window: Option<WindowHandle<MultiWorkspace>>,
    pub open_mode: OpenMode,
    pub env: Option<HashMap<String, String>>,
    pub open_in_dev_container: bool,
}

impl Default for OpenOptions {
    fn default() -> Self {
        Self {
            visible: None,
            focus: None,
            workspace_matching: WorkspaceMatching::default(),
            add_dirs_to_sidebar: true,
            wait: false,
            requesting_window: None,
            open_mode: OpenMode::default(),
            env: None,
            open_in_dev_container: false,
        }
    }
}

impl OpenOptions {
    fn should_reuse_existing_window(&self) -> bool {
        !matches!(
            self.workspace_matching,
            WorkspaceMatching::None | WorkspaceMatching::MatchSubpaths
        ) && self.open_mode != OpenMode::NewWindow
    }
}

/// The result of opening a workspace via [`open_paths`], [`Workspace::new_local`],
/// or [`Workspace::open_workspace_for_paths`].
pub struct OpenResult {
    pub window: WindowHandle<MultiWorkspace>,
    pub workspace: Entity<Workspace>,
    pub opened_items: Vec<Option<anyhow::Result<Box<dyn ItemHandle>>>>,
}

/// Opens a workspace by its database ID, used for restoring empty workspaces with unsaved content.
pub fn open_workspace_by_id(
    workspace_id: WorkspaceId,
    app_state: Arc<AppState>,
    requesting_window: Option<WindowHandle<MultiWorkspace>>,
    keeps_saved_state_while_restoring: bool,
    cx: &mut App,
) -> Task<anyhow::Result<WindowHandle<MultiWorkspace>>> {
    let project_handle = Project::local(
        app_state.client.clone(),
        app_state.managed_resources.clone(),
        app_state.user_store.clone(),
        app_state.languages.clone(),
        app_state.fs.clone(),
        None,
        project::LocalProjectFlags {
            init_worktree_trust: true,
            ..project::LocalProjectFlags::default()
        },
        cx,
    );

    let db = WorkspaceDb::global(cx);
    let kvp = db::kvp::KeyValueStore::global(cx);
    cx.spawn(async move |cx| {
        let serialized_workspace = db
            .workspace_for_id(workspace_id)
            .with_context(|| format!("Workspace {workspace_id:?} not found"))?;

        let centered_layout = serialized_workspace.centered_layout;

        let (window, workspace, opening_items) = if let Some(window) = requesting_window {
            let (workspace, opening_items) = window.update(cx, |multi_workspace, window, cx| {
                let workspace = cx.new(|cx| {
                    let mut workspace = Workspace::new(
                        Some(workspace_id),
                        project_handle.clone(),
                        app_state.clone(),
                        window,
                        cx,
                    );
                    workspace.centered_layout = centered_layout;
                    workspace.keeps_saved_state_while_restoring = keeps_saved_state_while_restoring;
                    workspace
                });
                let opening_items = workspace.update(cx, |workspace, _| {
                    PendingWorkspaceItems::new(workspace, Some(serialized_workspace), Vec::new())
                });
                multi_workspace.add(workspace.clone(), &*window, cx);
                (workspace, opening_items)
            })?;
            (window, workspace, opening_items)
        } else {
            let window_bounds_override = window_bounds_env_override();

            let (window_bounds, display) = if let Some(bounds) = window_bounds_override {
                (Some(WindowBounds::Windowed(bounds)), None)
            } else if let Some(display) = serialized_workspace.display
                && let Some(bounds) = serialized_workspace.window_bounds.as_ref()
            {
                (Some(bounds.0), Some(display))
            } else if let Some((display, bounds)) = persistence::read_default_window_bounds(&kvp) {
                (Some(bounds), Some(display))
            } else {
                (None, None)
            };

            let options = cx.update(|cx| {
                let mut options = (app_state.build_window_options)(display, cx);
                options.window_bounds = window_bounds;
                options
            });

            open_workspace_window(
                options,
                move |window, cx| {
                    let mut workspace =
                        Workspace::new(Some(workspace_id), project_handle, app_state, window, cx);
                    workspace.centered_layout = centered_layout;
                    workspace.keeps_saved_state_while_restoring = keeps_saved_state_while_restoring;
                    workspace
                },
                Some(serialized_workspace),
                Vec::new(),
                cx,
            )
            .await?
        };

        notify_if_database_failed(window, cx);
        window
            .update(cx, |_, window, cx| {
                workspace.update(cx, |_, cx| opening_items.open(window, cx))
            })?
            .await?;

        window.update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.serialize_workspace(window, cx);
            });
        })?;

        Ok(window)
    })
}

pub fn open_paths(
    abs_paths: &[PathBuf],
    app_state: Arc<AppState>,
    open_options: OpenOptions,
    cx: &mut App,
) -> Task<anyhow::Result<OpenResult>> {
    let abs_paths = abs_paths.to_vec();

    cx.spawn(async move |cx| {
        let mut reuse_target =
            find_existing_workspace(&abs_paths, &open_options, &ProjectHost::Local, cx);

        let mut creation_window = open_options.requesting_window;

        // Fallback: if no workspace contains the paths and all paths are files,
        // prefer an existing local workspace window (active window first).
        if open_options.should_reuse_existing_window() && reuse_target.is_none() {
            let all_paths = abs_paths.iter().map(|path| app_state.fs.metadata(path));
            let all_metadatas = futures::future::join_all(all_paths)
                .await
                .into_iter()
                .filter_map(|result| result.ok().flatten());

            if all_metadatas.into_iter().all(|file| !file.is_dir) {
                reuse_target = cx
                    .update(|cx| {
                        preferred_workspace_target(&ProjectHost::Local, OpenVisible::None, cx)
                    })
                    .or(reuse_target);
            }
        }

        // Fallback for directories: when no flag is specified and no existing
        // workspace matched, check the user's setting to decide whether to add
        // the directory as a new workspace in the active window's MultiWorkspace
        // or open a new window.
        // Skip when requesting_window is already set: the caller (e.g.
        // open_workspace_for_paths reusing an empty window) already chose the
        // target window, so we must not open the sidebar as a side-effect.
        if open_options.should_reuse_existing_window()
            && reuse_target.is_none()
            && creation_window.is_none()
        {
            let use_existing_window = open_options.add_dirs_to_sidebar;

            if use_existing_window {
                creation_window = cx.update(|cx| {
                    let active_window = cx
                        .active_window()
                        .and_then(|window| window.downcast::<MultiWorkspace>());

                    workspace_windows_for_location(&SerializedWorkspaceLocation::Local, cx)
                        .min_by_key(|window| Some(*window) != active_window)
                        .filter(|window| {
                            window
                                .read(cx)
                                .is_ok_and(|mw| mw.multi_workspace_enabled(cx))
                        })
                });

                if let Some(window) = creation_window {
                    window
                        .update(cx, |multi_workspace, _, cx| {
                            if AgentSettings::get_global(cx).threads_sidebar.auto_open {
                                multi_workspace.open_sidebar(cx);
                            } else {
                                // Opening the sidebar is also what pins the
                                // workspace we are about to navigate away from,
                                // so pin it here to keep it in this window.
                                multi_workspace.retain_active_workspace(cx);
                            }
                        })
                        .log_err();
                }
            }
        }

        let open_in_dev_container = open_options.open_in_dev_container;

        if let Some(WorkspaceOpenTarget {
            window: target_window,
            workspace: target_workspace,
            visible: open_visible,
        }) = reuse_target
        {
            let open_task = target_window
                .update(cx, |multi_workspace, window, cx| {
                    window.activate_window();
                    multi_workspace.activate(target_workspace.clone(), None, window, cx);
                    target_workspace.update(cx, |workspace, cx| {
                        if open_in_dev_container {
                            workspace.set_open_in_dev_container(true);
                        }
                        workspace.open_paths(
                            abs_paths,
                            OpenOptions {
                                visible: Some(open_visible),
                                ..Default::default()
                            },
                            None,
                            window,
                            cx,
                        )
                    })
                })?
                .await;

            _ = target_window.update(cx, |multi_workspace, _, cx| {
                let workspace = multi_workspace.workspace().clone();
                workspace.update(cx, |workspace, cx| {
                    for item in open_task.iter().flatten() {
                        if let Err(e) = item {
                            workspace.show_error(format!("Error: {e}"), cx);
                        }
                    }
                });
            });

            Ok(OpenResult {
                window: target_window,
                workspace: target_workspace,
                opened_items: open_task,
            })
        } else {
            let init = if open_in_dev_container {
                Some(Box::new(
                    |workspace: &mut Workspace,
                     _window: &mut Window,
                     _cx: &mut Context<Workspace>| {
                        workspace.set_open_in_dev_container(true);
                    },
                )
                    as Box<
                        dyn FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) + Send,
                    >)
            } else {
                None
            };
            let result = cx
                .update(move |cx| {
                    Workspace::new_local(
                        abs_paths,
                        app_state.clone(),
                        creation_window,
                        open_options.env,
                        init,
                        open_options.open_mode,
                        cx,
                    )
                })
                .await;

            if let Ok(ref result) = result {
                result
                    .window
                    .update(cx, |_, window, _cx| {
                        window.activate_window();
                    })
                    .log_err();
            }

            result
        }
    })
}
