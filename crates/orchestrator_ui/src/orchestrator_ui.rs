//! The coordinator and its tasks: real chats, each in its own copy of the
//! project, on this PC or the other one.

mod board;
mod changes;
mod chat;
mod check;
mod command;
mod coordinator;
mod earlier;
mod frame;
mod fresh;
mod manager;
mod models;
mod moving;
mod new_task;
mod open;
mod parts;
mod plans;
mod running;
mod settings_page;
mod task_bar;
mod task_list;
mod task_setup;
#[cfg(test)]
mod tests;
mod tools;
mod usage_page;
mod words;

pub use frame::Frame;
pub use manager::{Orchestrator, Unattended};
pub use settings_page::settings_page;
pub use usage_page::UsagePage;

use std::path::PathBuf;

use agent_ui::{AgentPanel, thread_metadata_store::ThreadMetadata};
use anyhow::{Context as _, Result};
use gpui::{AnyElement, App, SharedString, Task, WeakEntity, Window, prelude::*};
use ui::{ListItem, ListItemSpacing, prelude::*};
use util::{ResultExt as _, path_list::PathList};
use workspace::Workspace;

/// For `zed_actions::OpenSettingsAt`.
pub const SETTINGS_PATH: &str = "coordinator";

pub fn init(cx: &mut App) {
    init_in(paths::data_dir().join("orchestrator"), cx);
}

fn init_in(folder: PathBuf, cx: &mut App) {
    if manager::init(folder, cx).log_err().is_none() {
        return;
    }
    agent_ui::add_chat_banner(|_, thread, cx| task_bar::banner(thread, cx), cx);
    agent_ui::add_chat_end_note(check::end_note, cx);
    workspace::set_confirm_closing_zed(moving::confirm_closing, cx);
    cx.observe_new(|_: &mut Workspace, window, cx| {
        let Some(window) = window else {
            return;
        };
        cx.subscribe_in(&cx.entity(), window, |workspace, _, event, window, cx| {
            if matches!(event, workspace::Event::PanelAdded(_)) {
                add_frame(workspace, window, cx);
            }
        })
        .detach();
    })
    .detach();
}

/// Shows the tasks next to the chats of a window, once it has the chat panel.
fn add_frame(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
    let (Some(orchestrator), Some(panel), None) = (
        Orchestrator::global(cx),
        workspace.panel::<AgentPanel>(cx),
        workspace.chat_frame(),
    ) else {
        return;
    };
    let handle = cx.entity();
    let frame = cx.new(|cx| Frame::new(&handle, panel, orchestrator, window, cx));
    workspace.set_chat_frame(frame.into(), cx);
}

/// Shows what a task changed, with the buttons to approve or discard it.
pub fn review(id: orchestrator::TaskId, window: &mut Window, cx: &mut App) -> Task<Result<()>> {
    let shown = Orchestrator::global(cx)
        .and_then(|orchestrator| orchestrator.read(cx).task(id, cx))
        .context("These changes are not there any more");
    let task = match shown {
        Ok(shown) => shown.row.task,
        Err(error) => return Task::ready(Err(error)),
    };
    let chat = task.chat.filter(|chat| open::is_here(chat, cx));
    let opening = match &chat {
        Some(chat) => open::show(chat, window, cx),
        None => {
            let folder = Orchestrator::global(cx)
                .context("The Coordinator is off")
                .and_then(|orchestrator| orchestrator.read(cx).project_folder(&task.project));
            let folder = match folder {
                Ok(folder) => folder,
                Err(error) => return Task::ready(Err(error)),
            };
            let opening = open::open_folder(PathList::new(&[folder]), window, cx);
            window.spawn(cx, async move |_| opening.await.map(|_| ()))
        }
    };
    window.spawn(cx, async move |cx| {
        opening.await?;
        cx.update(|window, cx| {
            let frame = Frame::of_window(window, cx).context("The chat panel is still loading")?;
            let workspace = frame.read(cx).workspace.clone();
            workspace.update(cx, |workspace, cx| {
                workspace.close_page(window, cx);
                workspace.focus_panel::<AgentPanel>(window, cx);
            })?;
            frame.update(cx, |frame, cx| {
                if chat.is_none() {
                    frame.open_task(id, window, cx);
                }
                frame.show_changes(id, cx);
            });
            Ok(())
        })?
    })
}

/// Chats of tasks are in the list of tasks, and a coordinator is under its project,
/// so they are not between the other chats.
pub fn is_in_task_list(chat: &ThreadMetadata, cx: &App) -> bool {
    let Some(orchestrator) = Orchestrator::global(cx) else {
        return false;
    };
    let orchestrator = orchestrator.read(cx);
    let Some(session) = &chat.session_id else {
        // Zed knows no session for a chat without messages.
        return chat.title().as_deref() == Some(coordinator::TITLE)
            || orchestrator
                .new_coordinators
                .values()
                .any(|(thread, _)| *thread == chat.thread_id);
    };
    frame::page_of_chat(orchestrator, chat.agent_id.as_ref(), session.0.as_ref()).is_some()
}

/// The row of the coordinator under a project. Nothing for a project that a
/// coordinator can not work on.
pub fn coordinator_row(
    project: &PathList,
    workspace: Option<WeakEntity<Workspace>>,
    cx: &mut App,
) -> Option<AnyElement> {
    let orchestrator = Orchestrator::global(cx)?;
    let workspace = workspace?;
    let folder = project.ordered_paths().next()?.clone();
    let known = orchestrator.update(cx, |orchestrator, cx| orchestrator.project(&folder, cx))?;
    let is_open = workspace
        .upgrade()
        .filter(|workspace| workspace.read(cx).chat_fills_area(cx))
        .filter(|workspace| !workspace.read(cx).has_page())
        .and_then(|workspace| workspace.read(cx).chat_frame()?.downcast::<Frame>().ok())
        .is_some_and(|frame| frame.read(cx).is_coordinator_of(&known.key, cx));
    let (state, needs_input) = coordinator::summary_line(orchestrator.read(cx), &known.key, cx);
    Some(
        div()
            .px_1()
            .pb_1()
            .child(
                ListItem::new(SharedString::from(format!("coordinator-{}", known.key)))
                    .spacing(ListItemSpacing::Sparse)
                    .rounded()
                    .toggle_state(is_open)
                    .start_slot(Icon::new(IconName::ListTodo).size(IconSize::Small).color(
                        if needs_input {
                            Color::Warning
                        } else {
                            Color::Muted
                        },
                    ))
                    .child(v_flex().child(Label::new(coordinator::TITLE)).child(
                        parts::note(state).when(needs_input, |state| state.color(Color::Warning)),
                    ))
                    .on_click(move |_, window, cx| {
                        coordinator::open(
                            &known.key,
                            Some(folder.clone()),
                            workspace.clone(),
                            window,
                            cx,
                        );
                    }),
            )
            .into_any_element(),
    )
}
