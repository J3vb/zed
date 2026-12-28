use super::{
    ItemHandle, Member, OpenOptions, Pane, SplitDirection, Workspace, WorkspaceSettings, ui,
};
use anyhow::Context as _;
use gpui::{App, Context, Task, WeakEntity};
use project::ProjectPath;
use settings::Settings;
use std::path::PathBuf;
use std::sync::Arc;
use ui::Window;
use util::rel_path::RelPath;

impl Workspace {
    pub fn open_abs_path(
        &mut self,
        abs_path: PathBuf,
        options: OpenOptions,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        cx.spawn_in(window, async move |workspace, cx| {
            let open_paths_task_result = workspace
                .update_in(cx, |workspace, window, cx| {
                    workspace.open_paths(vec![abs_path.clone()], options, None, window, cx)
                })
                .with_context(|| format!("open abs path {abs_path:?} task spawn"))?
                .await;
            anyhow::ensure!(
                open_paths_task_result.len() == 1,
                "open abs path {abs_path:?} task returned incorrect number of results"
            );
            match open_paths_task_result
                .into_iter()
                .next()
                .expect("ensured single task result")
            {
                Some(open_result) => {
                    open_result.with_context(|| format!("open abs path {abs_path:?} task join"))
                }
                None => anyhow::bail!("open abs path {abs_path:?} task returned None"),
            }
        })
    }

    pub fn split_abs_path(
        &mut self,
        abs_path: PathBuf,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        let project_path_task =
            Workspace::project_path_for_path(self.project.clone(), &abs_path, visible, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (_, path) = project_path_task.await?;
            this.update_in(cx, |this, window, cx| this.split_path(path, window, cx))?
                .await
        })
    }

    /// Passing `None` for `pane` uses the default destination and honors
    /// `reveal_if_open`. Passing a pane explicitly limits reuse and opening to
    /// that pane.
    pub fn open_path(
        &mut self,
        path: impl Into<ProjectPath>,
        pane: Option<WeakEntity<Pane>>,
        focus_item: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        self.open_path_preview(path, pane, focus_item, false, true, window, cx)
    }

    pub fn open_path_preview(
        &mut self,
        path: impl Into<ProjectPath>,
        pane: Option<WeakEntity<Pane>>,
        focus_item: bool,
        allow_preview: bool,
        activate: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        let reveal_if_open = pane.is_none() && WorkspaceSettings::get_global(cx).reveal_if_open;
        let requested_pane = pane.unwrap_or_else(|| {
            self.last_active_center_pane.clone().unwrap_or_else(|| {
                self.panes
                    .first()
                    .expect("There must be an active pane")
                    .downgrade()
            })
        });

        let workspace = self.weak_self.clone();
        let project_path = path.into();
        let task = self.load_path(project_path.clone(), window, cx);
        window.spawn(cx, async move |cx| {
            let (project_entry_id, build_item) = task.await?;
            let pane = if reveal_if_open {
                workspace
                    .read_with(cx, |workspace, cx| {
                        workspace.pane_containing_project_item(
                            &requested_pane,
                            project_entry_id,
                            &project_path,
                            cx,
                        )
                    })
                    .ok()
                    .flatten()
                    .map(|pane| pane.downgrade())
                    .unwrap_or(requested_pane)
            } else {
                requested_pane
            };

            pane.update_in(cx, |pane, window, cx| {
                pane.open_item(
                    project_entry_id,
                    project_path,
                    focus_item,
                    allow_preview,
                    activate,
                    None,
                    window,
                    cx,
                    build_item,
                )
            })
        })
    }

    pub fn split_path(
        &mut self,
        path: impl Into<ProjectPath>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        self.split_path_preview(path, false, None, window, cx)
    }

    pub fn split_path_preview(
        &mut self,
        path: impl Into<ProjectPath>,
        allow_preview: bool,
        split_direction: Option<SplitDirection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<anyhow::Result<Box<dyn ItemHandle>>> {
        let pane = self.last_active_center_pane.clone().unwrap_or_else(|| {
            self.panes
                .first()
                .expect("There must be an active pane")
                .downgrade()
        });

        if let Member::Pane(center_pane) = &self.center.root
            && center_pane.read(cx).items_len() == 0
        {
            return self.open_path(path, Some(pane), true, window, cx);
        }

        let project_path = path.into();
        let task = self.load_path(project_path.clone(), window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let (project_entry_id, build_item) = task.await?;
            this.update_in(cx, move |this, window, cx| -> Option<_> {
                let pane = pane.upgrade()?;
                let new_pane = this.split_pane(
                    pane,
                    split_direction.unwrap_or(SplitDirection::Right),
                    window,
                    cx,
                );
                new_pane.update(cx, |new_pane, cx| {
                    Some(new_pane.open_item(
                        project_entry_id,
                        project_path,
                        true,
                        allow_preview,
                        true,
                        None,
                        window,
                        cx,
                        build_item,
                    ))
                })
            })
            .map(|option| option.context("pane was dropped"))?
        })
    }

    pub(super) fn open_readme(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<()> {
        if WorkspaceSettings::get_global(cx).on_new_window != settings::OnNewWindow::Readme
            || self.items(cx).next().is_some()
        {
            return Task::ready(());
        }

        let project = self.project.clone();
        let mut candidates = Vec::new();
        for worktree in project.read(cx).visible_worktrees(cx) {
            let worktree = worktree.read(cx);
            for file_name in [
                "README.md",
                "readme.md",
                "Readme.md",
                "README",
                "readme",
                "Readme",
                "README.txt",
                "readme.txt",
                "Readme.txt",
            ] {
                let Some(path) = RelPath::from_unix_str(file_name).ok() else {
                    continue;
                };
                let metadata = project
                    .read(cx)
                    .resolve_abs_path(&worktree.absolutize(path).to_string_lossy(), cx);
                let path = ProjectPath {
                    worktree_id: worktree.id(),
                    path: Arc::from(path),
                };
                candidates.push((path, metadata));
            }
        }
        let pane = self.active_pane().downgrade();
        cx.spawn_in(window, async move |workspace, cx| {
            for (path, metadata) in candidates {
                if !metadata.await.is_some_and(|metadata| metadata.is_file()) {
                    continue;
                }
                let worktree_id = path.worktree_id;
                let Ok(Some(task)) = workspace.update_in(cx, |workspace, window, cx| {
                    if WorkspaceSettings::get_global(cx).on_new_window
                        != settings::OnNewWindow::Readme
                        || workspace.items(cx).next().is_some()
                        || project.read(cx).worktree_for_id(worktree_id, cx).is_none()
                        || pane.upgrade().is_none()
                    {
                        return None;
                    }
                    Some(workspace.load_path(path.clone(), window, cx))
                }) else {
                    return;
                };
                let (entry_id, build_item) = match task.await {
                    Ok(loaded) => loaded,
                    Err(error) => {
                        log::debug!("Skipping README candidate {path:?}: {error:#}");
                        continue;
                    }
                };
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        if WorkspaceSettings::get_global(cx).on_new_window
                            != settings::OnNewWindow::Readme
                            || workspace.items(cx).next().is_some()
                            || project.read(cx).worktree_for_id(worktree_id, cx).is_none()
                        {
                            return;
                        }
                        let Some(pane) = pane.upgrade() else {
                            return;
                        };
                        let focus_item = workspace.owns_window_chrome();
                        pane.update(cx, |pane, cx| {
                            pane.open_item(
                                entry_id, path, focus_item, true, true, None, window, cx,
                                build_item,
                            );
                        });
                    })
                    .ok();
                return;
            }
        })
    }
}
