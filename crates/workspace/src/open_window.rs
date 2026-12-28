use super::{ItemHandle, MultiWorkspace, SerializedWorkspace, Workspace, ui};
use anyhow::{Context as _, Result};
use collections::HashSet;
use gpui::{AppContext, AsyncApp, Context, Entity, Task, WindowHandle, WindowOptions};
use project::ProjectPath;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use ui::Window;
use util::ResultExt;

struct StopRestoringOnDrop {
    restoring_workspace: Rc<Cell<bool>>,
    restoring_from: Rc<RefCell<Option<SerializedWorkspace>>>,
}

impl Drop for StopRestoringOnDrop {
    fn drop(&mut self) {
        self.restoring_workspace.set(false);
        self.restoring_from.borrow_mut().take();
    }
}

pub(super) type OpenedItems = Vec<Option<Result<Box<dyn ItemHandle>>>>;

pub(super) struct PendingWorkspaceItems {
    pub(super) serialized_workspace: Option<SerializedWorkspace>,
    pub(super) project_paths: Vec<(PathBuf, Option<ProjectPath>)>,
    restoring: Option<StopRestoringOnDrop>,
}

pub(super) async fn open_workspace_window(
    options: WindowOptions,
    build_workspace: impl FnOnce(&mut Window, &mut Context<Workspace>) -> Workspace + 'static,
    serialized_workspace: Option<SerializedWorkspace>,
    project_paths: Vec<(PathBuf, Option<ProjectPath>)>,
    cx: &mut AsyncApp,
) -> Result<(
    WindowHandle<MultiWorkspace>,
    Entity<Workspace>,
    PendingWorkspaceItems,
)> {
    let initialized = Rc::new(Cell::new(None));
    let window = cx
        .open_window(options, {
            let initialized = initialized.clone();
            move |window, cx| {
                let workspace = cx.new(|cx| build_workspace(window, cx));
                // The window can be saved or closed as soon as GPUI publishes it, before
                // this task resumes. Install the restore state while building the window.
                let opening_items = workspace.update(cx, |workspace, _| {
                    PendingWorkspaceItems::new(workspace, serialized_workspace, project_paths)
                });
                initialized.set(Some((workspace.clone(), opening_items)));
                cx.new(|cx| MultiWorkspace::new(workspace, window, cx))
            }
        })
        .await?;
    let (workspace, opening_items) = initialized
        .take()
        .context("workspace window was opened without initializing its workspace")?;
    Ok((window, workspace, opening_items))
}

impl PendingWorkspaceItems {
    pub(super) fn new(
        workspace: &mut Workspace,
        serialized_workspace: Option<SerializedWorkspace>,
        project_paths: Vec<(PathBuf, Option<ProjectPath>)>,
    ) -> Self {
        let restoring = serialized_workspace
            .as_ref()
            .filter(|_| workspace.keeps_saved_state_while_restoring)
            .map(|serialized_workspace| {
                workspace.restoring_workspace.set(true);
                workspace
                    .restoring_from
                    .replace(Some(serialized_workspace.clone()));
                StopRestoringOnDrop {
                    restoring_workspace: workspace.restoring_workspace.clone(),
                    restoring_from: workspace.restoring_from.clone(),
                }
            });
        Self {
            serialized_workspace,
            project_paths,
            restoring,
        }
    }

    pub(super) fn open(
        self,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) -> Task<Result<OpenedItems>> {
        let restored_items = self.serialized_workspace.map(|serialized_workspace| {
            Workspace::load_workspace(
                serialized_workspace,
                self.project_paths
                    .iter()
                    .map(|(_, project_path)| project_path)
                    .cloned()
                    .collect(),
                window,
                cx,
            )
        });
        finish_opening_items(
            restored_items,
            self.project_paths,
            self.restoring,
            window,
            cx,
        )
    }
}

pub(super) fn open_items(
    workspace: &mut Workspace,
    serialized_workspace: Option<SerializedWorkspace>,
    project_paths: Vec<(PathBuf, Option<ProjectPath>)>,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) -> Task<Result<OpenedItems>> {
    PendingWorkspaceItems::new(workspace, serialized_workspace, project_paths).open(window, cx)
}

fn finish_opening_items(
    restored_items: Option<Task<Result<Vec<Option<Box<dyn ItemHandle>>>>>>,
    mut project_paths_to_open: Vec<(PathBuf, Option<ProjectPath>)>,
    restoring: Option<StopRestoringOnDrop>,
    window: &Window,
    cx: &Context<Workspace>,
) -> Task<Result<OpenedItems>> {
    cx.spawn_in(window, async move |workspace, cx| {
        let _restoring = restoring;
        let mut opened_items = Vec::with_capacity(project_paths_to_open.len());

        if let Some(restored_items) = restored_items {
            let restored_items = restored_items.await?;

            let restored_project_paths = restored_items
                .iter()
                .filter_map(|item| {
                    cx.update(|_, cx| item.as_ref()?.project_path(cx))
                        .ok()
                        .flatten()
                })
                .collect::<HashSet<_>>();

            for restored_item in restored_items {
                opened_items.push(restored_item.map(Ok));
            }

            project_paths_to_open
                .iter_mut()
                .for_each(|(_, project_path)| {
                    if let Some(project_path_to_open) = project_path
                        && restored_project_paths.contains(project_path_to_open)
                    {
                        *project_path = None;
                    }
                });
        } else {
            for _ in 0..project_paths_to_open.len() {
                opened_items.push(None);
            }
        }
        assert!(opened_items.len() == project_paths_to_open.len());

        let tasks =
            project_paths_to_open
                .into_iter()
                .enumerate()
                .map(|(ix, (abs_path, project_path))| {
                    let workspace = workspace.clone();
                    cx.spawn(async move |cx| {
                        let file_project_path = project_path?;
                        let abs_path_task = workspace.update(cx, |workspace, cx| {
                            workspace.project().update(cx, |project, cx| {
                                project.resolve_abs_path(abs_path.to_string_lossy().as_ref(), cx)
                            })
                        });

                        // We only want to open file paths here. If one of the items
                        // here is a directory, it was already opened further above
                        // with a `find_or_create_worktree`.
                        if let Ok(task) = abs_path_task
                            && task.await.is_none_or(|p| p.is_file())
                        {
                            return Some((
                                ix,
                                workspace
                                    .update_in(cx, |workspace, window, cx| {
                                        workspace.open_path(
                                            file_project_path,
                                            None,
                                            true,
                                            window,
                                            cx,
                                        )
                                    })
                                    .log_err()?
                                    .await,
                            ));
                        }
                        None
                    })
                });

        let tasks = tasks.collect::<Vec<_>>();

        let tasks = futures::future::join_all(tasks);
        for (ix, path_open_result) in tasks.await.into_iter().flatten() {
            opened_items[ix] = Some(path_open_result);
        }

        Ok(opened_items)
    })
}
