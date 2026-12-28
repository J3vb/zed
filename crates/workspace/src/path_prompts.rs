use super::{
    AppState, MultiWorkspace, OpenMode, OpenOptions, OpenResult, PathList,
    SerializedWorkspaceLocation, Workspace, WorkspaceMatching, WorkspaceSettings, open_paths, ui,
    workspace_error, workspace_windows_for_location,
};
use futures::channel::oneshot;
use gpui::{App, Context, PathPromptOptions, TaskExt};
use project::DirectoryLister;
use settings::Settings;
use std::path::PathBuf;
use std::sync::Arc;
use ui::Window;
use ui::prelude::*;
use util::ResultExt;

pub(super) fn prompt_and_open_paths(
    app_state: Arc<AppState>,
    options: PathPromptOptions,
    create_new_window: bool,
    cx: &mut App,
) {
    let workspace_window =
        workspace_windows_for_location(&SerializedWorkspaceLocation::Local, cx).next();

    if let Some(workspace_window) = workspace_window {
        workspace_window
            .update(cx, |multi_workspace, window, cx| {
                let workspace = multi_workspace.workspace().clone();
                workspace.update(cx, |workspace, cx| {
                    prompt_for_open_path_and_open(
                        workspace,
                        app_state,
                        options,
                        if create_new_window {
                            OpenPathPromptMode::NewWindow
                        } else {
                            OpenPathPromptMode::CurrentWindow
                        },
                        window,
                        cx,
                    );
                });
            })
            .ok();
    } else {
        let task = Workspace::new_local(
            Vec::new(),
            app_state.clone(),
            None,
            None,
            None,
            OpenMode::Activate,
            cx,
        );
        cx.spawn(async move |cx| {
            let OpenResult { window, .. } = task.await?;
            window.update(cx, |multi_workspace, window, cx| {
                window.activate_window();
                let workspace = multi_workspace.workspace().clone();
                workspace.update(cx, |workspace, cx| {
                    prompt_for_open_path_and_open(
                        workspace,
                        app_state,
                        options,
                        OpenPathPromptMode::SelectPath,
                        window,
                        cx,
                    );
                });
            })?;
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }
}

pub fn prompt_for_open_path_and_open(
    workspace: &mut Workspace,
    app_state: Arc<AppState>,
    options: PathPromptOptions,
    mode: OpenPathPromptMode,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let paths = workspace.prompt_for_open_path(
        options,
        DirectoryLister::Local(workspace.project().clone(), app_state.fs.clone()),
        mode,
        window,
        cx,
    );
    let multi_workspace_handle = window.window_handle().downcast::<MultiWorkspace>();
    cx.spawn_in(window, async move |workspace, cx| {
        let Some(OpenPathPromptResult {
            paths,
            open_in_new_window,
        }) = paths.await.log_err().flatten()
        else {
            return;
        };
        if !open_in_new_window {
            let is_local = workspace
                .read_with(cx, |workspace, cx| workspace.project().read(cx).is_local())
                .unwrap_or(false);
            if is_local
                && !futures::future::join_all(paths.iter().map(|path| app_state.fs.is_dir(path)))
                    .await
                    .into_iter()
                    .any(|is_directory| is_directory)
            {
                let Ok(task) = workspace.update_in(cx, |workspace, window, cx| {
                    let visible = if workspace
                        .project()
                        .read(cx)
                        .visible_worktrees(cx)
                        .next()
                        .is_none()
                    {
                        OpenVisible::All
                    } else {
                        OpenVisible::None
                    };
                    workspace.open_paths(
                        paths,
                        OpenOptions {
                            visible: Some(visible),
                            ..OpenOptions::default()
                        },
                        None,
                        window,
                        cx,
                    )
                }) else {
                    return;
                };
                for result in task.await.into_iter().flatten() {
                    if let Err(error) = result {
                        workspace
                            .update(cx, |workspace, cx| workspace.show_error(error, cx))
                            .ok();
                    }
                }
                return;
            }
            if let Some(handle) = multi_workspace_handle {
                if let Ok(task) = handle.update(cx, |multi_workspace, window, cx| {
                    multi_workspace.open_project(paths, OpenMode::Activate, window, cx)
                }) {
                    task.await.log_err();
                }
                return;
            }
        }
        if let Ok(task) = workspace.update_in(cx, |_, _, cx| {
            open_paths(
                &paths,
                app_state,
                OpenOptions {
                    open_mode: OpenMode::NewWindow,
                    workspace_matching: WorkspaceMatching::None,
                    ..OpenOptions::default()
                },
                cx,
            )
        }) {
            task.await.log_err();
        }
    })
    .detach();
}

/// Controls which types of items should be made visible in the project panel
/// when opened.
#[derive(Debug, Clone)]
pub enum OpenVisible {
    /// Make all opened items visible (both files and directories).
    All,
    /// Don't make any opened items visible.
    None,
    /// Only make opened files visible, not directories.
    OnlyFiles,
    /// Only make opened directories visible, not files.
    OnlyDirectories,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OpenPathPromptMode {
    SelectPath,
    CurrentWindow,
    NewWindow,
}

#[derive(Debug)]
pub struct OpenPathPromptResult {
    pub paths: Vec<PathBuf>,
    pub open_in_new_window: bool,
}

pub(super) enum WorkspaceLocation {
    // Valid local paths or SSH project to serialize
    Location(SerializedWorkspaceLocation, PathList),
    // No valid location found to serialize
    None,
}

pub(super) type PromptForNewPath = Box<
    dyn Fn(
        &mut Workspace,
        DirectoryLister,
        Option<String>,
        &mut Window,
        &mut Context<Workspace>,
    ) -> oneshot::Receiver<Option<Vec<PathBuf>>>,
>;

pub(super) type PromptForOpenPath = Box<
    dyn Fn(
        &mut Workspace,
        DirectoryLister,
        OpenPathPromptMode,
        &mut Window,
        &mut Context<Workspace>,
    ) -> oneshot::Receiver<Option<OpenPathPromptResult>>,
>;

impl Workspace {
    pub fn prompt_for_open_path(
        &mut self,
        mut path_prompt_options: PathPromptOptions,
        lister: DirectoryLister,
        mode: OpenPathPromptMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Option<OpenPathPromptResult>> {
        // TODO: If `on_prompt_for_open_path` is set, we should always use it
        // rather than gating on `use_system_path_prompts`. This would let tests
        // inject a mock without also having to disable the setting.
        if !lister.is_local(cx) || !WorkspaceSettings::get_global(cx).use_system_path_prompts {
            let prompt = self.on_prompt_for_open_path.take().unwrap();
            let rx = prompt(self, lister, mode, window, cx);
            self.on_prompt_for_open_path = Some(prompt);
            rx
        } else {
            let (tx, rx) = oneshot::channel();
            if path_prompt_options.prompt.is_none() {
                path_prompt_options.prompt = match mode {
                    OpenPathPromptMode::SelectPath => None,
                    OpenPathPromptMode::CurrentWindow => Some("Open in This Window"),
                    OpenPathPromptMode::NewWindow => Some("Open in New Window"),
                }
                .map(SharedString::from);
            }
            let abs_path = cx.prompt_for_paths(path_prompt_options);

            cx.spawn_in(window, async move |workspace, cx| {
                let Ok(result) = abs_path.await else {
                    return Ok(());
                };

                match result {
                    Ok(result) => {
                        tx.send(result.map(|paths| OpenPathPromptResult {
                            paths,
                            open_in_new_window: mode == OpenPathPromptMode::NewWindow,
                        }))
                        .ok();
                    }
                    Err(err) => {
                        let rx = workspace.update_in(cx, |workspace, window, cx| {
                            workspace
                                .show_error(workspace_error::PortalError::new(err.to_string()), cx);
                            let prompt = workspace.on_prompt_for_open_path.take().unwrap();
                            let rx = prompt(workspace, lister, mode, window, cx);
                            workspace.on_prompt_for_open_path = Some(prompt);
                            rx
                        })?;
                        if let Ok(path) = rx.await {
                            tx.send(path).ok();
                        }
                    }
                };
                anyhow::Ok(())
            })
            .detach();

            rx
        }
    }

    pub fn prompt_for_new_path(
        &mut self,
        lister: DirectoryLister,
        suggested_name: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> oneshot::Receiver<Option<Vec<PathBuf>>> {
        if self.project.read(cx).is_via_collab()
            || self.project.read(cx).is_via_remote_server()
            || !WorkspaceSettings::get_global(cx).use_system_path_prompts
        {
            let prompt = self.on_prompt_for_new_path.take().unwrap();
            let rx = prompt(self, lister, suggested_name, window, cx);
            self.on_prompt_for_new_path = Some(prompt);
            return rx;
        }

        let (tx, rx) = oneshot::channel();
        cx.spawn_in(window, async move |workspace, cx| {
            let abs_path = workspace.update(cx, |workspace, cx| {
                let relative_to = workspace
                    .most_recent_active_path(cx)
                    .and_then(|p| p.parent().map(|p| p.to_path_buf()))
                    .or_else(|| {
                        let project = workspace.project.read(cx);
                        project.visible_worktrees(cx).find_map(|worktree| {
                            Some(worktree.read(cx).as_local()?.abs_path().to_path_buf())
                        })
                    })
                    .or_else(std::env::home_dir)
                    .unwrap_or_else(|| PathBuf::from(""));
                cx.prompt_for_new_path(&relative_to, suggested_name.as_deref())
            })?;
            let abs_path = match abs_path.await? {
                Ok(path) => path,
                Err(err) => {
                    let rx = workspace.update_in(cx, |workspace, window, cx| {
                        workspace
                            .show_error(workspace_error::PortalError::new(err.to_string()), cx);

                        let prompt = workspace.on_prompt_for_new_path.take().unwrap();
                        let rx = prompt(workspace, lister, suggested_name, window, cx);
                        workspace.on_prompt_for_new_path = Some(prompt);
                        rx
                    })?;
                    if let Ok(path) = rx.await {
                        tx.send(path).ok();
                    }
                    return anyhow::Ok(());
                }
            };

            tx.send(abs_path.map(|path| vec![path])).ok();
            anyhow::Ok(())
        })
        .detach();

        rx
    }
}
