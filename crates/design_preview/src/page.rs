use gpui::{AnyElement, App, Context, FocusHandle, Focusable, Render, SharedString, Window};
use ui::{ThreadItem, prelude::*};
use workspace::Workspace;

use crate::{Connection, orchestrator, preview, scheduled_tasks};

/// Fills the area right of the left menu with the screen in [`crate::Preview::page`].
pub(crate) struct PreviewPage {
    focus_handle: FocusHandle,
}

impl Focusable for PreviewPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for PreviewPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = preview(cx).map_or("", |preview| preview.page.as_str());
        div()
            .track_focus(&self.focus_handle)
            .size_full()
            .child(if page.starts_with("scheduled") {
                scheduled_tasks::page(cx)
            } else if page == "usage" {
                orchestrator::usage(cx)
            } else {
                orchestrator::project_page(cx)
            })
    }
}

pub(crate) fn show(
    page: &str,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let stands_in_for_chat =
        !page.starts_with("scheduled") && !matches!(page, "" | "none" | "usage");
    workspace.show_status_bar_below_page(stands_in_for_chat);
    if matches!(page, "" | "none") {
        if workspace.page::<PreviewPage>().is_some() {
            workspace.close_page(window, cx);
        }
    } else if workspace.page::<PreviewPage>().is_none() {
        let page = cx.new(|cx| PreviewPage {
            focus_handle: cx.focus_handle(),
        });
        workspace.show_page(page, window, cx);
    }
}

/// Id, label, icon and whether it is open.
pub fn left_menu_items(cx: &App) -> Vec<(&'static str, &'static str, IconName, bool)> {
    let Some(page) = preview(cx)
        .map(|preview| preview.page.as_str())
        .filter(|page| !page.is_empty())
    else {
        return Vec::new();
    };
    vec![
        (
            "left-menu-scheduled-tasks",
            "Scheduled tasks",
            IconName::Clock,
            page.starts_with("scheduled"),
        ),
        ("left-menu-usage", "Usage", IconName::Gauge, page == "usage"),
    ]
}

/// Chats that only exist in the preview, below their project in the thread list.
pub fn project_threads(project: &str, cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    if project != "Bookshelf" || preview.page.is_empty() {
        return None;
    }
    let (coordinator, color): (SharedString, _) = match preview.page.as_str() {
        _ if preview.connection == Connection::Off => {
            ("Desktop, waiting for Qwen".into(), Color::Warning)
        }
        "stopped" | "laptop_back" => ("Desktop, 2 questions".into(), Color::Warning),
        _ => ("Desktop, 1 question".into(), Color::Warning),
    };
    let selected = !matches!(preview.page.as_str(), "none" | "usage");
    let row = |id: &'static str, title: &'static str| {
        ThreadItem::new(id, title)
            .icon(IconName::ZedAgent)
            .base_bg(cx.theme().colors().surface_background)
    };
    Some(
        v_flex()
            .w_full()
            .child(
                row("coordinator-chat", "Coordinator")
                    .timestamp(coordinator)
                    .timestamp_color(color)
                    .selected(selected),
            )
            .child(row("regex-chat", "Explain a regex").timestamp("Laptop, 1d"))
            .into_any_element(),
    )
}
