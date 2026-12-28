use super::{OpenMode, OpenResult, Workspace, WorkspaceDb, ui};
use crate::security_modal::SecurityModal;
use anyhow::Result;
use futures::Future;
use futures::channel::oneshot;
use gpui::{App, Context, Entity, Task};
use project::Worktree;
use project::trusted_worktrees::TrustedWorktrees;
use remote::RemoteConnectionIdentity;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use ui::Window;
use util::ResultExt;

impl Workspace {
    /// Call the given callback with a workspace whose project is local or remote via WSL (allowing host access).
    ///
    /// If the given workspace has a local project, then it will be passed
    /// to the callback. Otherwise, a new empty window will be created.
    pub fn with_local_workspace<T, F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        callback: F,
    ) -> Task<Result<T>>
    where
        T: 'static,
        F: 'static + FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> T,
    {
        if self.project.read(cx).is_local() {
            Task::ready(Ok(callback(self, window, cx)))
        } else {
            let env = self.project.read(cx).cli_environment(cx);
            let task = Self::new_local(
                Vec::new(),
                self.app_state.clone(),
                None,
                env,
                None,
                OpenMode::Activate,
                cx,
            );
            cx.spawn_in(window, async move |_vh, cx| {
                let OpenResult {
                    window: multi_workspace_window,
                    ..
                } = task.await?;
                multi_workspace_window.update(cx, |multi_workspace, window, cx| {
                    let workspace = multi_workspace.workspace().clone();
                    workspace.update(cx, |workspace, cx| callback(workspace, window, cx))
                })
            })
        }
    }

    /// Call the given callback with a workspace whose project is local or remote via WSL (allowing host access).
    ///
    /// If the given workspace has a local project, then it will be passed
    /// to the callback. Otherwise, a new empty window will be created.
    pub fn with_local_or_wsl_workspace<T, F>(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        callback: F,
    ) -> Task<Result<T>>
    where
        T: 'static,
        F: 'static + FnOnce(&mut Workspace, &mut Window, &mut Context<Workspace>) -> T,
    {
        let project = self.project.read(cx);
        if project.is_local() || project.is_via_wsl_with_host_interop(cx) {
            Task::ready(Ok(callback(self, window, cx)))
        } else {
            let env = self.project.read(cx).cli_environment(cx);
            let task = Self::new_local(
                Vec::new(),
                self.app_state.clone(),
                None,
                env,
                None,
                OpenMode::Activate,
                cx,
            );
            cx.spawn_in(window, async move |_vh, cx| {
                let OpenResult {
                    window: multi_workspace_window,
                    ..
                } = task.await?;
                multi_workspace_window.update(cx, |multi_workspace, window, cx| {
                    let workspace = multi_workspace.workspace().clone();
                    workspace.update(cx, |workspace, cx| callback(workspace, window, cx))
                })
            })
        }
    }

    pub fn worktrees<'a>(&self, cx: &'a App) -> impl 'a + Iterator<Item = Entity<Worktree>> {
        self.project.read(cx).worktrees(cx)
    }

    pub fn visible_worktrees<'a>(
        &self,
        cx: &'a App,
    ) -> impl 'a + Iterator<Item = Entity<Worktree>> {
        self.project.read(cx).visible_worktrees(cx)
    }

    pub fn worktree_scans_complete(&self, cx: &App) -> impl Future<Output = ()> + 'static + use<> {
        let futures = self
            .worktrees(cx)
            .filter_map(|worktree| worktree.read(cx).as_local())
            .map(|worktree| worktree.scan_complete())
            .collect::<Vec<_>>();
        async move {
            for future in futures {
                future.await;
            }
        }
    }

    pub fn show_worktree_trust_security_modal(
        &mut self,
        toggle: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if toggle {
            self.worktree_trust_prompt_check = None;
        }
        if let Some(security_modal) = self.active_modal::<SecurityModal>(cx) {
            if toggle {
                security_modal.update(cx, |security_modal, cx| {
                    security_modal.dismiss(cx);
                })
            } else {
                security_modal.update(cx, |security_modal, cx| {
                    security_modal.refresh_restricted_paths(cx);
                });
            }
        } else if toggle {
            self.open_worktree_trust_security_modal(window, cx);
        } else {
            self.check_worktree_trust_prompt(window, cx);
        }
    }

    pub fn is_directory_trusted(&self, directory: &Path, cx: &mut Context<Self>) -> bool {
        let Some(trusted_worktrees) = TrustedWorktrees::try_get_global(cx) else {
            return true;
        };
        let worktree_store = self.project().read(cx).worktree_store();
        let worktree_id = worktree_store.read(cx).worktrees().find_map(|worktree| {
            let worktree = worktree.read(cx);
            (worktree.abs_path().as_ref() == directory).then(|| worktree.id())
        });
        worktree_id.is_some_and(|worktree_id| {
            trusted_worktrees.update(cx, |trusted_worktrees, cx| {
                trusted_worktrees.can_trust(&worktree_store, worktree_id, cx)
            })
        })
    }

    pub fn request_directory_trust(
        &mut self,
        directory: Arc<Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if self.is_directory_trusted(&directory, cx) {
            return Task::ready(true);
        }

        self.worktree_trust_prompt_check = None;
        match self.active_modal::<SecurityModal>(cx) {
            Some(security_modal) => security_modal.update(cx, |security_modal, cx| {
                security_modal.refresh_restricted_paths(cx);
            }),
            None => self.open_worktree_trust_security_modal(window, cx),
        }
        let Some(security_modal) = self.active_modal::<SecurityModal>(cx) else {
            log::warn!("Could not ask to trust {directory:?}, treating it as not trusted");
            return Task::ready(false);
        };

        let (closed_tx, closed_rx) = oneshot::channel();
        let closed_subscription = cx.observe_release(&security_modal, move |_, _, _| {
            closed_tx.send(()).ok();
        });
        cx.spawn(async move |workspace, cx| {
            closed_rx.await.ok();
            drop(closed_subscription);
            workspace
                .update(cx, |workspace, cx| {
                    workspace.is_directory_trusted(&directory, cx)
                })
                .unwrap_or(false)
        })
    }

    pub fn inherit_restricted_worktrees(
        &mut self,
        source_workspace: &Entity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        if source_workspace.entity_id() == cx.entity_id() {
            return Task::ready(());
        }
        let Some((source_paths, source_connection_identity)) =
            source_workspace.read(cx).restricted_worktree_paths(cx)
        else {
            return Task::ready(());
        };
        let Some((restricted_paths, connection_identity)) = self.restricted_worktree_paths(cx)
        else {
            return Task::ready(());
        };

        let db = WorkspaceDb::global(cx);
        cx.spawn_in(window, async move |workspace, cx| {
            let source_has_undecided_worktrees = db
                .has_undecided_restricted_worktrees(source_paths, source_connection_identity)
                .await
                .log_err()
                .unwrap_or(true);
            if source_has_undecided_worktrees {
                return;
            }
            db.keep_worktrees_restricted(restricted_paths, connection_identity);
            workspace
                .update(cx, |workspace, cx| {
                    workspace.worktree_trust_prompt_check = None;
                    if let Some(security_modal) = workspace.active_modal::<SecurityModal>(cx) {
                        security_modal.update(cx, |security_modal, cx| {
                            security_modal.dismiss_inherited_restriction(cx);
                        });
                    }
                })
                .ok();
        })
    }

    fn restricted_worktree_paths(
        &self,
        cx: &App,
    ) -> Option<(Vec<Arc<Path>>, Option<RemoteConnectionIdentity<'static>>)> {
        let trusted_worktrees = TrustedWorktrees::try_get_global(cx)?;
        let project = self.project().read(cx);
        let restricted_paths = trusted_worktrees
            .read(cx)
            .restricted_worktrees(&project.worktree_store(), cx)
            .into_iter()
            .map(|(_, abs_path)| abs_path)
            .collect::<Vec<_>>();
        if restricted_paths.is_empty() {
            return None;
        }
        let connection_identity = project
            .remote_connection_identity(cx)
            .map(RemoteConnectionIdentity::into_owned);
        Some((restricted_paths, connection_identity))
    }

    fn check_worktree_trust_prompt(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((restricted_paths, connection_identity)) = self.restricted_worktree_paths(cx)
        else {
            return;
        };

        let db = WorkspaceDb::global(cx);
        self.worktree_trust_prompt_check = Some(cx.spawn_in(window, async move |workspace, cx| {
            let has_undecided_worktrees = db
                .has_undecided_restricted_worktrees(restricted_paths, connection_identity)
                .await
                .log_err()
                .unwrap_or(true);
            if has_undecided_worktrees {
                workspace
                    .update_in(cx, |workspace, window, cx| {
                        if workspace.active_modal::<SecurityModal>(cx).is_none() {
                            workspace.open_worktree_trust_security_modal(window, cx);
                        }
                    })
                    .ok();
            }
        }));
    }

    pub(super) fn open_worktree_trust_security_modal(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_restricted_worktrees = TrustedWorktrees::has_restricted_worktrees(
            &self.project().read(cx).worktree_store(),
            cx,
        );
        if has_restricted_worktrees {
            let project = self.project().read(cx);
            let remote_host = project
                .remote_connection_identity(cx)
                .map(RemoteConnectionIdentity::into_owned);
            let worktree_store = project.worktree_store().downgrade();
            let home_dir_task = if project.is_local() {
                Task::ready(std::env::home_dir())
            } else {
                let resolve_task = project.resolve_abs_path("~", cx);
                cx.spawn(async |_, _| {
                    let resolved_path = resolve_task
                        .await
                        .and_then(|path| path.into_abs_path())
                        .map(PathBuf::from);
                    resolved_path
                })
            };
            self.toggle_modal(window, cx, |window, cx| {
                SecurityModal::new(worktree_store, remote_host, home_dir_task, window, cx)
            });
        }
    }
}
