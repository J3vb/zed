use super::{OpenOptions, OpenVisible, Workspace, ui};
use crate::security_modal::SecurityModal;
use futures::channel::oneshot;
use gpui::{App, Context, Task};
use project::WorktreeId;
use project::trusted_worktrees::TrustedWorktrees;
use std::path::{Path, PathBuf};
use ui::Window;
use url::Url;

impl Workspace {
    fn is_link_source_trusted(&self, worktree_id: WorktreeId, cx: &mut App) -> Option<bool> {
        let trusted_worktrees = TrustedWorktrees::try_get_global(cx)?;
        let project = self.project().read(cx);
        project.worktree_for_id(worktree_id, cx)?;
        let worktree_store = project.worktree_store();
        Some(trusted_worktrees.update(cx, |trusted_worktrees, cx| {
            trusted_worktrees.require_trust(&worktree_store, worktree_id, cx)
        }))
    }

    /// Requests trust before following a link originating in workspace content.
    pub fn request_link_source_trust(
        &mut self,
        worktree_id: WorktreeId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        match self.is_link_source_trusted(worktree_id, cx) {
            Some(true) => return Task::ready(true),
            None => return Task::ready(false),
            Some(false) => {}
        }

        self.worktree_trust_prompt_check = None;
        match self.active_modal::<SecurityModal>(cx) {
            Some(modal) => modal.update(cx, |modal, cx| modal.refresh_restricted_paths(cx)),
            None => self.open_worktree_trust_security_modal(window, cx),
        }
        let Some(modal) = self.active_modal::<SecurityModal>(cx) else {
            return Task::ready(false);
        };
        let (closed_sender, closed_receiver) = oneshot::channel();
        let closed_subscription = cx.observe_release(&modal, move |_, _, _| {
            closed_sender.send(()).ok();
        });
        let project = self.project().downgrade();
        cx.spawn(async move |workspace, cx| {
            let closed = closed_receiver.await.is_ok();
            drop(closed_subscription);
            closed
                && workspace
                    .update(cx, |workspace, cx| {
                        workspace.project().downgrade() == project
                            && workspace.is_link_source_trusted(worktree_id, cx) == Some(true)
                    })
                    .unwrap_or(false)
        })
    }

    /// Opens a URL or file path, intelligently routing to the appropriate handler:
    ///
    /// - `http://` and `https://` URLs are opened in the system's default browser
    /// - `file://` URIs are opened as files in the editor
    /// - Paths without a URL scheme are treated as file paths:
    ///   - Absolute paths are opened directly
    ///   - Relative paths are first resolved against `base_path` (if provided),
    ///     then against visible project worktrees
    /// - Other URI schemes (e.g., `mailto:`, `vscode:`) are passed to the system handler
    ///
    /// # Arguments
    /// * `url_or_path` - The URL or file path to open
    /// * `base_path` - Optional base directory for resolving relative paths (e.g., the
    ///   directory containing a markdown file). If not provided, relative paths are
    ///   resolved against project worktrees.
    ///
    /// This method provides a unified way to handle links that may be either URLs
    /// or file paths, such as those found in markdown documents, terminal output,
    /// or LSP responses.
    pub fn open_url_or_file(
        &mut self,
        url_or_path: &str,
        base_path: Option<&Path>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut open_abs_path = |this: &mut Self, path, cx: &mut _| {
            let url_or_path = url_or_path.to_owned();
            let task = this.open_abs_path(
                path,
                OpenOptions {
                    visible: Some(OpenVisible::None),
                    ..Default::default()
                },
                window,
                cx,
            );
            (**cx)
                .spawn(async move |cx| {
                    if task.await.is_err() {
                        cx.update(|cx| cx.open_url(&url_or_path));
                    }
                })
                .detach();
        };

        if let Ok(url) = Url::parse(url_or_path) {
            match url.scheme() {
                "http" | "https" => cx.open_url(url_or_path),
                "file" => open_abs_path(self, PathBuf::from(url.path()), cx),
                _ => cx.open_url(url_or_path),
            }
            return;
        }

        // Not a valid URL - treat as a file path
        let project = self.project();
        let path_style = project.read(cx).path_style(cx);
        let project_is_local = project.read(cx).is_local();

        // If it's an absolute path, open it directly
        if path_style.has_root(Path::new(url_or_path)) {
            open_abs_path(self, PathBuf::from(url_or_path), cx);
            return;
        }

        let path = Path::new(url_or_path);
        // Try to resolve relative path against base_path first
        let path_from_base = if let Some(base) = base_path {
            let resolved_path = path_style.join(base, path);
            if project_is_local {
                if resolved_path.exists() {
                    open_abs_path(self, resolved_path, cx);
                    return;
                }
                None
            } else {
                Some(resolved_path)
            }
        } else {
            None
        };

        // Try to resolve against project worktrees
        let project_path = project.update(cx, |project, cx| {
            path_from_base
                .as_deref()
                .and_then(|base_path| project.find_project_path(base_path, cx))
                .or_else(|| project.find_project_path(path, cx))
        });
        if let Some(project_path) = project_path {
            let url_or_path = url_or_path.to_owned();
            let task = self.open_path(project_path, None, true, window, cx);
            (**cx)
                .spawn(async move |cx| {
                    if task.await.is_err() {
                        cx.update(|cx| cx.open_url(&url_or_path));
                    }
                })
                .detach();
            return;
        }

        // Couldn't resolve as a file path - try opening as URL anyway
        // (the OS might be able to handle it)
        cx.open_url(url_or_path);
    }
}
