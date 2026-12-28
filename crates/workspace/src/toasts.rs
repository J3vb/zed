use super::{Workspace, ui};
use crate::notifications::NotificationId;
use gpui::{App, ClipboardItem, Entity, WeakEntity};
use project::{Project, ProjectPath};
use std::borrow::Cow;
use std::sync::Arc;
use ui::Window;
use util::ResultExt;

#[derive(Clone)]
pub struct Toast {
    pub(super) id: NotificationId,
    pub(super) message: Cow<'static, str>,
    pub(super) autohide: bool,
    pub(super) on_click: Option<(Cow<'static, str>, Arc<dyn Fn(&mut Window, &mut App)>)>,
}

impl Toast {
    pub fn new<I: Into<Cow<'static, str>>>(id: NotificationId, message: I) -> Self {
        Toast {
            id,
            message: message.into(),
            on_click: None,
            autohide: false,
        }
    }

    pub fn on_click<F, M>(mut self, message: M, on_click: F) -> Self
    where
        M: Into<Cow<'static, str>>,
        F: Fn(&mut Window, &mut App) + 'static,
    {
        self.on_click = Some((message.into(), Arc::new(on_click)));
        self
    }

    pub fn autohide(mut self) -> Self {
        self.autohide = true;
        self
    }
}

/// Opens a permalink for the selected file on its Git hosting provider.
pub fn open_file_permalink(
    project: Entity<Project>,
    project_path: ProjectPath,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    handle_file_permalink(project, project_path, workspace, false, window, cx);
}

/// Copies a permalink for the selected file on its Git hosting provider.
pub fn copy_file_permalink(
    project: Entity<Project>,
    project_path: ProjectPath,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    handle_file_permalink(project, project_path, workspace, true, window, cx);
}

fn handle_file_permalink(
    project: Entity<Project>,
    project_path: ProjectPath,
    workspace: WeakEntity<Workspace>,
    copy: bool,
    window: &mut Window,
    cx: &mut App,
) {
    let permalink_task = project.update(cx, |project, cx| {
        project.get_file_permalink(&project_path, cx)
    });

    window
        .spawn(cx, async move |cx| match permalink_task.await {
            Ok(permalink) => {
                cx.update(|_, cx| {
                    if copy {
                        cx.write_to_clipboard(ClipboardItem::new_string(permalink.to_string()));
                    } else {
                        cx.open_url(permalink.as_ref());
                    }
                })
                .ok();
            }
            Err(err) => {
                let action = if copy {
                    "copy file permalink"
                } else {
                    "open file permalink"
                };
                let message = format!("Failed to {action}: {err}");
                anyhow::Result::<()>::Err(err).log_err();

                workspace
                    .update(cx, |workspace, cx| {
                        struct FilePermalinkAction;
                        workspace.show_toast(
                            Toast::new(NotificationId::unique::<FilePermalinkAction>(), message),
                            cx,
                        );
                    })
                    .ok();
            }
        })
        .detach();
}

impl PartialEq for Toast {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.message == other.message
            && self.on_click.is_some() == other.on_click.is_some()
    }
}
