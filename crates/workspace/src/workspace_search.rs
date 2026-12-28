use super::*;

pub async fn get_any_active_multi_workspace(
    app_state: Arc<AppState>,
    mut cx: AsyncApp,
) -> anyhow::Result<WindowHandle<MultiWorkspace>> {
    // find an existing workspace to focus and show call controls
    let active_window = activate_any_workspace_window(&mut cx);
    if active_window.is_none() {
        cx.update(|cx| {
            Workspace::new_local(
                vec![],
                app_state.clone(),
                None,
                None,
                None,
                OpenMode::Activate,
                cx,
            )
        })
        .await?;
    }
    activate_any_workspace_window(&mut cx).context("could not open zed")
}

pub fn activate_any_workspace_window(cx: &mut AsyncApp) -> Option<WindowHandle<MultiWorkspace>> {
    cx.update(|cx| {
        if let Some(workspace_window) = cx
            .active_window()
            .and_then(|window| window.downcast::<MultiWorkspace>())
        {
            return Some(workspace_window);
        }

        for window in cx.windows() {
            if let Some(workspace_window) = window.downcast::<MultiWorkspace>() {
                workspace_window
                    .update(cx, |_, window, _| window.activate_window())
                    .ok();
                return Some(workspace_window);
            }
        }
        None
    })
}

pub struct WorkspaceOpenTarget {
    pub window: WindowHandle<MultiWorkspace>,
    pub workspace: Entity<Workspace>,
    pub visible: OpenVisible,
}

fn matches_remote_location(
    connection: &RemoteConnectionOptions,
    requested: &RemoteConnectionOptions,
) -> bool {
    match (connection, requested) {
        (RemoteConnectionOptions::Ssh(_), RemoteConnectionOptions::Ssh(_)) => {
            connection.identity() == requested.identity()
        }
        (RemoteConnectionOptions::Wsl(connection), RemoteConnectionOptions::Wsl(requested)) => {
            // The WSL username is not consistently populated in the workspace location, so ignore it for now.
            connection.distro_name == requested.distro_name
        }
        (
            RemoteConnectionOptions::Docker(connection),
            RemoteConnectionOptions::Docker(requested),
        ) => connection.container_id == requested.container_id,
        #[cfg(any(test, feature = "test-support"))]
        (RemoteConnectionOptions::Mock(connection), RemoteConnectionOptions::Mock(requested)) => {
            connection.id == requested.id
        }
        _ => false,
    }
}

fn matches_requested_host(project: &Project, requested: &ProjectHost<'_>, cx: &App) -> bool {
    match requested {
        ProjectHost::Local => project.is_local(),
        ProjectHost::Remote(requested) => {
            let Some(connection) = project.remote_connection_options(cx) else {
                return false;
            };

            if !matches_remote_location(connection, requested) {
                return false;
            }

            match (connection, *requested) {
                (
                    RemoteConnectionOptions::Ssh(options),
                    RemoteConnectionOptions::Ssh(requested_options),
                ) => {
                    // SSH arguments can override the host and user.
                    // Normalize the args to make None == Some(vec![]) for comparison.
                    options.args.as_deref().unwrap_or_default()
                        == requested_options.args.as_deref().unwrap_or_default()
                }
                (
                    RemoteConnectionOptions::Docker(options),
                    RemoteConnectionOptions::Docker(requested_options),
                ) => options.remote_user == requested_options.remote_user,
                _ => true,
            }
        }
    }
}

pub fn workspace_windows_for_location<'a>(
    serialized_location: &'a SerializedWorkspaceLocation,
    cx: &'a App,
) -> impl Iterator<Item = WindowHandle<MultiWorkspace>> + 'a {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<MultiWorkspace>())
        .filter(move |multi_workspace| {
            multi_workspace.read(cx).is_ok_and(|multi_workspace| {
                multi_workspace.workspaces().any(|workspace| {
                    let project = workspace.read(cx).project.read(cx);

                    match (project.remote_connection_options(cx), serialized_location) {
                        (Some(connection), SerializedWorkspaceLocation::Remote(requested)) => {
                            matches_remote_location(connection, requested)
                        }
                        (None, SerializedWorkspaceLocation::Local) => project.is_local(),
                        _ => false,
                    }
                })
            })
        })
}

pub(super) fn preferred_workspace_target(
    host: &ProjectHost<'_>,
    visible: OpenVisible,
    cx: &App,
) -> Option<WorkspaceOpenTarget> {
    let target_for_window = |window: WindowHandle<MultiWorkspace>| {
        let multi_workspace = window.read(cx).ok()?;
        let active_workspace = multi_workspace.workspace();
        let matches_host = |workspace: &Entity<Workspace>| {
            matches_requested_host(workspace.read(cx).project.read(cx), host, cx)
        };

        let workspace = if matches_host(active_workspace) {
            active_workspace
        } else {
            multi_workspace
                .workspaces()
                .find(|workspace| *workspace != active_workspace && matches_host(workspace))?
        };

        Some(WorkspaceOpenTarget {
            window,
            workspace: workspace.clone(),
            visible: visible.clone(),
        })
    };

    let active_window = cx
        .active_window()
        .and_then(|window| window.downcast::<MultiWorkspace>());

    if let Some(window) = active_window
        && let Some(target) = target_for_window(window)
    {
        Some(target)
    } else {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .filter(|window| Some(*window) != active_window)
            .find_map(target_for_window)
    }
}

/// `ssh://` URL paths arrive unconverted, because each remote has its own path style. Every
/// candidate converts its own copy, so the caller's paths reach a fresh connection unchanged.
fn paths_for_candidate<'a>(
    abs_paths: &'a [impl AsRef<Path>],
    host: &ProjectHost<'_>,
    path_style: PathStyle,
) -> Vec<&'a Path> {
    abs_paths
        .iter()
        .map(|path| {
            let path = path.as_ref();
            match (host, path.to_str()) {
                (ProjectHost::Remote(_), Some(url_path)) => {
                    Path::new(util::paths::url_path_to_path(url_path, path_style))
                }
                _ => path,
            }
        })
        .collect()
}

pub fn find_existing_workspace(
    abs_paths: &[impl AsRef<Path>],
    open_options: &OpenOptions,
    host: &ProjectHost<'_>,
    cx: &mut AsyncApp,
) -> Option<WorkspaceOpenTarget> {
    cx.update(|cx| {
        let mut existing = None;
        let mut best_match = None;
        let active_window = cx.active_window();

        if open_options.workspace_matching != WorkspaceMatching::None {
            for window in cx
                .windows()
                .into_iter()
                .filter_map(|window| window.downcast::<MultiWorkspace>())
            {
                if let Ok(multi_workspace) = window.read(cx) {
                    let active_workspace = multi_workspace.workspace();
                    for workspace in std::iter::once(active_workspace).chain(
                        multi_workspace
                            .workspaces()
                            .filter(|workspace| *workspace != active_workspace),
                    ) {
                        let workspace_ref = workspace.read(cx);
                        let project = workspace_ref.project.read(cx);

                        if !matches_requested_host(project, host, cx) {
                            continue;
                        }

                        let paths = paths_for_candidate(abs_paths, host, project.path_style(cx));
                        let visibility = match open_options.workspace_matching {
                            WorkspaceMatching::None => None,
                            WorkspaceMatching::MatchExact => {
                                project.visibility_for_paths(&paths, true, cx)
                            }
                            WorkspaceMatching::MatchSubpaths => {
                                project.visibility_for_subpaths(&paths, cx)
                            }
                            WorkspaceMatching::MatchSubdirectory => {
                                project.visibility_for_paths(&paths, false, cx)
                            }
                        };

                        let match_priority = visibility
                            .map(|visible| (visible, Some(window.into()) == active_window));
                        if match_priority > best_match {
                            existing = Some(WorkspaceOpenTarget {
                                window,
                                workspace: workspace.clone(),
                                visible: OpenVisible::All,
                            });
                            best_match = match_priority;
                        }
                    }
                }
            }

            if existing.is_none()
                && open_options.workspace_matching == WorkspaceMatching::MatchSubdirectory
            {
                existing = preferred_workspace_target(host, OpenVisible::All, cx);
            }

            let all_paths_are_files = existing.as_ref().is_some_and(|target| {
                let workspace = target.workspace.read(cx);
                let project = workspace.project.read(cx);
                let path_style = workspace.path_style(cx);
                let paths = paths_for_candidate(abs_paths, host, path_style);

                !paths.iter().any(|path| {
                    let path = util::paths::SanitizedPath::new(path);

                    project
                        .worktrees(cx)
                        .filter_map(|worktree| {
                            let worktree = worktree.read(cx);
                            let abs_path = worktree.abs_path();

                            let relative_path = path_style
                                .strip_prefix(path.as_ref(), abs_path.as_ref())
                                .ok()?;
                            let relative_path = RelPath::new(relative_path, path_style).ok()?;

                            worktree.entry_for_path(&relative_path)
                        })
                        .any(|entry| entry.is_dir())
                })
            });

            if open_options.wait && existing.is_some() && all_paths_are_files {
                existing = preferred_workspace_target(host, OpenVisible::None, cx).or(existing);
            }
        }

        existing
    })
}
