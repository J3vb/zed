use super::{RequestedProject, restorable_workspaces};
use fs::Fs;
use futures::FutureExt;
use futures::future::FusedFuture;
use gpui::{App, AsyncApp, EntityId, WindowHandle};
use project::Project;
use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use util::ResultExt;
use util::paths::{PathStyle, SanitizedPath};
use workspace::notifications::NotificationId;
use workspace::{AppState, MultiWorkspace, Toast};

pub(super) async fn restore_local_windows(
    app_state: &Arc<AppState>,
    requested: RequestedProject,
    mut restore_wait: &mut (impl FusedFuture<Output = ()> + Unpin),
    cx: &mut AsyncApp,
) -> bool {
    let fs = app_state.fs.clone();
    let mut windows_to_restore = cx
        .spawn({
            let app_state = app_state.clone();
            let fs = fs.clone();
            async move |cx| {
                let mut multi_workspaces = restorable_workspaces(cx, &app_state).await?;
                if requested.joins_restored_windows {
                    multi_workspaces.sort_by_key(|multi_workspace| {
                        let roots = multi_workspace.active_workspace.paths.paths();
                        requested
                            .paths
                            .iter()
                            .any(|path| roots.iter().any(|root| path.starts_with(root)))
                    });
                }
                let mut windows_to_restore = Vec::new();
                for multi_workspace in multi_workspaces {
                    windows_to_restore.extend(
                        requested
                            .window_to_restore(fs.as_ref(), multi_workspace)
                            .await,
                    );
                }
                Some(windows_to_restore)
            }
        })
        .fuse();
    let windows_to_restore = futures::select_biased! {
        windows_to_restore = windows_to_restore => windows_to_restore,
        () = restore_wait => return false,
    };

    let mut error_count = 0;
    let mut restored_in_time = true;
    for multi_workspace in windows_to_restore.into_iter().flatten() {
        let saved = multi_workspace.active_workspace;
        let state = multi_workspace.state;
        let restored_project = Rc::new(Cell::new(None));
        let project_created = cx.update(|cx| {
            cx.observe_new::<Project>({
                let restored_project = restored_project.clone();
                move |_, _, cx| {
                    if restored_project.get().is_none() {
                        restored_project.set(Some(cx.entity_id()));
                    }
                }
            })
        });
        let restoring =
            cx.update(|cx| workspace::open_saved_workspace(&saved, app_state.clone(), true, cx));
        drop(project_created);
        let mut restoring = restoring
            .then({
                let mut cx = cx.clone();
                let fs = fs.clone();
                let workspace_id = saved.workspace_id;
                async move |window| {
                    let window = window?;
                    workspace::restore_native_window_state(window, workspace_id, &mut cx);
                    workspace::apply_restored_multiworkspace_state(window, &state, fs, &mut cx)
                        .await;
                    anyhow::Ok(window)
                }
            })
            .boxed_local()
            .fuse();
        let restored = futures::select_biased! {
            restored = restoring => Some(restored),
            () = restore_wait => None,
        };
        match restored {
            Some(Ok(window)) => {
                window
                    .update(cx, |_, window, _| window.activate_window())
                    .log_err();
            }
            Some(Err(error)) => {
                log::error!("Failed to restore workspace: {error:#}");
                error_count += 1;
            }
            None => {
                let window = restored_project
                    .get()
                    .and_then(|project| cx.update(|cx| window_of_project(project, cx)));
                if let Some(window) = window {
                    window
                        .update(cx, |_, window, _| window.activate_window())
                        .log_err();
                    cx.spawn(async move |_| {
                        restoring.await.log_err();
                    })
                    .detach();
                }
                restored_in_time = false;
                break;
            }
        }
    }
    if error_count > 0 {
        let message = restore_errors_message(error_count);
        cx.update(|cx| show_toast_in_active_workspace(&message, cx));
    }
    restored_in_time
}

fn window_of_project(project: EntityId, cx: &App) -> Option<WindowHandle<MultiWorkspace>> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<MultiWorkspace>())
        .find(|window| {
            window.read(cx).is_ok_and(|multi_workspace| {
                multi_workspace
                    .workspaces()
                    .any(|workspace| workspace.read(cx).project().entity_id() == project)
            })
        })
}

pub(super) async fn resolved_paths(fs: &dyn Fs, paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut resolved = Vec::with_capacity(paths.len());
    for path in paths {
        let path = fs.canonicalize(path).await.unwrap_or_else(|_| path.clone());
        resolved.push(
            SanitizedPath::from_arc(Arc::from(path.as_path()))
                .as_path()
                .to_path_buf(),
        );
    }
    resolved
}

pub(super) fn outermost_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|path| {
            !paths
                .iter()
                .any(|other| other != *path && path.starts_with(other))
        })
        .cloned()
        .collect()
}

pub(super) async fn repository_paths(fs: &dyn Fs, paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut repositories = Vec::with_capacity(paths.len());
    for path in paths {
        repositories.push(
            match project::discover_root_repo_common_dir(path, fs).await {
                Some(common_dir) if !project::is_submodule_git_dir(&common_dir) => {
                    project::repo_identity_path(&common_dir, PathStyle::local()).to_path_buf()
                }
                _ => path.clone(),
            },
        );
    }
    repositories
}

pub(super) fn restore_errors_message(error_count: usize) -> String {
    if error_count == 1 {
        "Failed to restore 1 workspace. Check logs for details.".to_string()
    } else {
        format!(
            "Failed to restore {} workspaces. Check logs for details.",
            error_count
        )
    }
}

pub(super) fn show_toast_in_active_workspace(message: &str, cx: &mut App) -> bool {
    if let Some(window) = cx.active_window()
        && let Some(multi_workspace) = window.downcast::<MultiWorkspace>()
    {
        multi_workspace
            .update(cx, |multi_workspace, _, cx| {
                multi_workspace.workspace().update(cx, |workspace, cx| {
                    workspace.show_toast(
                        Toast::new(NotificationId::unique::<()>(), message.to_string()),
                        cx,
                    )
                });
            })
            .ok();
        return true;
    }
    false
}
