use super::{
    AppState, GlobalAnyActiveCall, ItemHandle, MultiWorkspace, ProjectGroupKey,
    SerializedWorkspace, Workspace, WorkspaceDb, WorkspaceId, open_items, persistence,
    window_bounds_env_override,
};
use anyhow::{Context as _, Result};
use client::{ErrorExt, proto};
use futures::channel::oneshot;
use gpui::{App, AppContext, AsyncApp, Entity, Task, WeakEntity, WindowBounds, WindowHandle};
use project::{Project, ProjectPath};
use remote::remote_client::ConnectionIdentifier;
use remote::{RemoteClientDelegate, RemoteConnection, RemoteConnectionOptions};
use std::path::PathBuf;
use std::sync::Arc;
use uuid::Uuid;

pub fn open_remote_project_with_new_connection(
    window: WindowHandle<MultiWorkspace>,
    remote_connection: Arc<dyn RemoteConnection>,
    cancel_rx: oneshot::Receiver<()>,
    delegate: Arc<dyn RemoteClientDelegate>,
    app_state: Arc<AppState>,
    paths: Vec<PathBuf>,
    cx: &mut App,
) -> Task<Result<(Option<Entity<Workspace>>, Vec<Option<Box<dyn ItemHandle>>>)>> {
    cx.spawn(async move |cx| {
        let (workspace_id, serialized_workspace) =
            deserialize_remote_project(remote_connection.connection_options(), paths.clone(), cx)
                .await?;

        let session = match cx
            .update(|cx| {
                remote::RemoteClient::new(
                    ConnectionIdentifier::Workspace(workspace_id.0),
                    remote_connection,
                    cancel_rx,
                    delegate,
                    cx,
                )
            })
            .await?
        {
            Some(result) => result,
            None => return Ok((None, Vec::new())),
        };

        let project = cx.update(|cx| {
            project::Project::remote(
                session,
                app_state.client.clone(),
                app_state.managed_resources.clone(),
                app_state.user_store.clone(),
                app_state.languages.clone(),
                app_state.fs.clone(),
                true,
                cx,
            )
        });

        let (workspace, items) = open_remote_project_inner(
            project,
            paths,
            workspace_id,
            serialized_workspace,
            app_state,
            window,
            None,
            None,
            cx,
        )
        .await?;
        Ok((Some(workspace), items))
    })
}

pub fn open_remote_project_with_existing_connection(
    connection_options: RemoteConnectionOptions,
    project: Entity<Project>,
    paths: Vec<PathBuf>,
    app_state: Arc<AppState>,
    window: WindowHandle<MultiWorkspace>,
    provisional_project_group_key: Option<ProjectGroupKey>,
    source_workspace: Option<WeakEntity<Workspace>>,
    cx: &mut AsyncApp,
) -> Task<Result<(Entity<Workspace>, Vec<Option<Box<dyn ItemHandle>>>)>> {
    cx.spawn(async move |cx| {
        let (workspace_id, serialized_workspace) =
            deserialize_remote_project(connection_options.clone(), paths.clone(), cx).await?;

        open_remote_project_inner(
            project,
            paths,
            workspace_id,
            serialized_workspace,
            app_state,
            window,
            provisional_project_group_key,
            source_workspace,
            cx,
        )
        .await
    })
}

async fn open_remote_project_inner(
    project: Entity<Project>,
    paths: Vec<PathBuf>,
    workspace_id: WorkspaceId,
    serialized_workspace: Option<SerializedWorkspace>,
    app_state: Arc<AppState>,
    window: WindowHandle<MultiWorkspace>,
    provisional_project_group_key: Option<ProjectGroupKey>,
    source_workspace: Option<WeakEntity<Workspace>>,
    cx: &mut AsyncApp,
) -> Result<(Entity<Workspace>, Vec<Option<Box<dyn ItemHandle>>>)> {
    let mut project_paths_to_open = vec![];
    let mut project_path_errors = vec![];

    for path in paths {
        let result = cx
            .update(|cx| {
                Workspace::project_path_for_path(project.clone(), path.as_path(), true, cx)
            })
            .await;
        match result {
            Ok((_, project_path)) => {
                project_paths_to_open.push((path, Some(project_path)));
            }
            Err(error) => {
                project_path_errors.push(error);
            }
        };
    }

    if project_paths_to_open.is_empty() {
        return Err(project_path_errors.pop().context("no paths given")?);
    }

    let workspace = window.update(cx, |multi_workspace, window, cx| {
        let new_workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Some(workspace_id),
                project.clone(),
                app_state.clone(),
                window,
                cx,
            );
            workspace.update_history(cx);

            if let Some(ref serialized) = serialized_workspace {
                workspace.centered_layout = serialized.centered_layout;
            }

            workspace
        });

        if let Some(project_group_key) = provisional_project_group_key.clone() {
            multi_workspace.activate_provisional_workspace(
                new_workspace.clone(),
                project_group_key,
                window,
                cx,
            );
        } else {
            multi_workspace.activate(new_workspace.clone(), source_workspace, window, cx);
        }
        new_workspace
    })?;

    let db = cx.update(|cx| WorkspaceDb::global(cx));
    let toolchains = db.toolchains(workspace_id).await?;
    for (toolchain, worktree_path, path) in toolchains {
        project
            .update(cx, |this, cx| {
                let Some(worktree_id) =
                    this.find_worktree(&worktree_path, cx)
                        .and_then(|(worktree, rel_path)| {
                            if rel_path.is_empty() {
                                Some(worktree.read(cx).id())
                            } else {
                                None
                            }
                        })
                else {
                    return Task::ready(None);
                };

                this.activate_toolchain(ProjectPath { worktree_id, path }, toolchain, cx)
            })
            .await;
    }

    let items = window
        .update(cx, |_, window, cx| {
            window.activate_window();
            workspace.update(cx, |workspace, cx| {
                open_items(
                    workspace,
                    serialized_workspace,
                    project_paths_to_open,
                    window,
                    cx,
                )
            })
        })?
        .await?;

    if project_path_errors.is_empty()
        && items.iter().all(Option::is_none)
        && let Ok(task) = window.update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| workspace.open_readme(window, cx))
        })
    {
        task.await;
    }

    workspace.update(cx, |workspace, cx| {
        for error in project_path_errors {
            if error.error_code() == proto::ErrorCode::DevServerProjectPathDoesNotExist {
                if let Some(path) = error.error_tag("path") {
                    workspace.show_error(format!("'{path}' does not exist"), cx)
                }
            } else {
                workspace.show_error(format!("{error}"), cx)
            }
        }
    });

    Ok((
        workspace,
        items.into_iter().map(|item| item?.ok()).collect(),
    ))
}

fn deserialize_remote_project(
    connection_options: RemoteConnectionOptions,
    paths: Vec<PathBuf>,
    cx: &AsyncApp,
) -> Task<Result<(WorkspaceId, Option<SerializedWorkspace>)>> {
    let db = cx.update(|cx| WorkspaceDb::global(cx));
    cx.background_spawn(async move {
        let remote_connection_id = db
            .get_or_create_remote_connection(connection_options)
            .await?;

        let serialized_workspace = db.remote_workspace_for_roots(&paths, remote_connection_id);

        let workspace_id = if let Some(workspace_id) =
            serialized_workspace.as_ref().map(|workspace| workspace.id)
        {
            workspace_id
        } else {
            db.next_id().await?
        };

        Ok((workspace_id, serialized_workspace))
    })
}

pub fn join_in_room_project(
    project_id: u64,
    follow_user_id: u64,
    app_state: Arc<AppState>,
    cx: &mut App,
) -> Task<Result<()>> {
    let windows = cx.windows();
    cx.spawn(async move |cx| {
        let existing_window_and_workspace: Option<(
            WindowHandle<MultiWorkspace>,
            Entity<Workspace>,
        )> = windows.into_iter().find_map(|window_handle| {
            window_handle
                .downcast::<MultiWorkspace>()
                .and_then(|window_handle| {
                    window_handle
                        .update(cx, |multi_workspace, _window, cx| {
                            multi_workspace
                                .workspaces()
                                .find(|workspace| {
                                    workspace.read(cx).project().read(cx).remote_id()
                                        == Some(project_id)
                                })
                                .map(|workspace| (window_handle, workspace.clone()))
                        })
                        .unwrap_or(None)
                })
        });

        let multi_workspace_window =
            if let Some((existing_window, target_workspace)) = existing_window_and_workspace {
                existing_window
                    .update(cx, |multi_workspace, window, cx| {
                        multi_workspace.activate(target_workspace, None, window, cx);
                    })
                    .ok();
                existing_window
            } else {
                let active_call = cx.update(|cx| GlobalAnyActiveCall::global(cx).clone());
                let project = cx
                    .update(|cx| {
                        active_call.0.join_project(
                            project_id,
                            app_state.languages.clone(),
                            app_state.fs.clone(),
                            cx,
                        )
                    })
                    .await?;

                let window_bounds_override = window_bounds_env_override();
                let app_state_for_window = app_state.clone();
                cx.update(|cx| {
                    let mut options = (app_state.build_window_options)(None, cx);
                    options.window_bounds = window_bounds_override.map(WindowBounds::Windowed);
                    cx.open_window(options, move |window, cx| {
                        let workspace = cx.new(|cx| {
                            Workspace::new(
                                Default::default(),
                                project,
                                app_state_for_window,
                                window,
                                cx,
                            )
                        });
                        cx.new(|cx| MultiWorkspace::new(workspace, window, cx))
                    })
                })
                .await?
            };

        multi_workspace_window.update(cx, |multi_workspace, window, cx| {
            cx.activate(true);
            window.activate_window();

            // We set the active workspace above, so this is the correct workspace.
            let workspace = multi_workspace.workspace().clone();
            workspace.update(cx, |workspace, cx| {
                let follow_peer_id = GlobalAnyActiveCall::try_global(cx)
                    .and_then(|call| call.0.peer_id_for_user_in_room(follow_user_id, cx))
                    .or_else(|| {
                        // If we couldn't follow the given user, follow the host instead.
                        let collaborator = workspace
                            .project()
                            .read(cx)
                            .collaborators()
                            .values()
                            .find(|collaborator| collaborator.is_host)?;
                        Some(collaborator.peer_id)
                    });

                if let Some(follow_peer_id) = follow_peer_id {
                    workspace.follow(follow_peer_id, window, cx);
                }
            });
        })?;

        anyhow::Ok(())
    })
}

#[derive(Debug)]
pub struct WorkspacePosition {
    pub window_bounds: Option<WindowBounds>,
    pub display: Option<Uuid>,
    pub centered_layout: bool,
}

pub fn remote_workspace_position_from_db(
    connection_options: RemoteConnectionOptions,
    paths_to_open: &[PathBuf],
    cx: &App,
) -> Task<Result<WorkspacePosition>> {
    let paths = paths_to_open.to_vec();
    let db = WorkspaceDb::global(cx);
    let kvp = db::kvp::KeyValueStore::global(cx);

    cx.background_spawn(async move {
        let remote_connection_id = db
            .get_or_create_remote_connection(connection_options)
            .await
            .context("fetching serialized ssh project")?;
        let serialized_workspace = db.remote_workspace_for_roots(&paths, remote_connection_id);

        let (window_bounds, display) = if let Some(bounds) = window_bounds_env_override() {
            (Some(WindowBounds::Windowed(bounds)), None)
        } else {
            let restorable_bounds = serialized_workspace
                .as_ref()
                .and_then(|workspace| {
                    Some((workspace.display?, workspace.window_bounds.map(|b| b.0)?))
                })
                .or_else(|| persistence::read_default_window_bounds(&kvp));

            if let Some((serialized_display, serialized_bounds)) = restorable_bounds {
                (Some(serialized_bounds), Some(serialized_display))
            } else {
                (None, None)
            }
        };

        let centered_layout = serialized_workspace
            .as_ref()
            .map(|w| w.centered_layout)
            .unwrap_or(false);

        Ok(WorkspacePosition {
            window_bounds,
            display,
            centered_layout,
        })
    })
}
