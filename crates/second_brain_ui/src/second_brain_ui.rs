//! The Second Brain page, and the link that gives agents in Zed access to it.

mod agent_link;
mod agent_writes_tab;
mod note_editor;
mod notes_tab;
mod pc_notes;
mod pc_views;
mod second_brain_page;
mod store;

use std::path::PathBuf;

use gpui::{App, Window, actions, prelude::*};
use second_brain::AgentWriteStatus;
use workspace::{MultiWorkspace, Toast, Workspace, notifications::NotificationId};

pub use agent_link::can_give_to_agents;
pub use pc_notes::{NotesOnPcs, notes_on_pcs};
pub use second_brain_page::SecondBrainPage;
pub use store::{SecondBrainStore, StoreEvent};

actions!(
    second_brain,
    [
        /// Opens the page with the notes of all projects.
        OpenSecondBrain,
    ]
);

pub fn init(cx: &mut App) {
    init_with_state_dir(paths::data_dir().join("second_brain"), cx);
}

fn init_with_state_dir(state_dir: PathBuf, cx: &mut App) {
    SecondBrainStore::init_global(state_dir, cx);

    cx.observe_new(|workspace: &mut Workspace, window, cx| {
        workspace.register_action(|workspace, _: &OpenSecondBrain, window, cx| {
            SecondBrainPage::open(workspace, window, cx);
        });
        let Some(window) = window else {
            return;
        };
        cx.subscribe_in(
            &SecondBrainStore::global(cx),
            window,
            |workspace, _, event, window, cx| match event {
                StoreEvent::AgentWrote(write) => show_agent_write(workspace, write, window, cx),
                StoreEvent::AgentWriteResolved(id) => {
                    workspace.dismiss_toast(&agent_write_toast_id(id), cx);
                }
                StoreEvent::FolderChanged
                | StoreEvent::NotesChanged
                | StoreEvent::SyncStatusChanged
                | StoreEvent::OtherPcChanged => {}
            },
        )
        .detach();
    })
    .detach();
}

struct AgentWriteToast;

fn agent_write_toast_id(write_id: &str) -> NotificationId {
    NotificationId::composite::<AgentWriteToast>(gpui::ElementId::Name(write_id.to_string().into()))
}

fn show_agent_write(
    workspace: &mut Workspace,
    write: &second_brain::AgentWrite,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    let is_visible = window
        .root::<MultiWorkspace>()
        .flatten()
        .is_none_or(|multi_workspace| *multi_workspace.read(cx).workspace() == cx.entity());
    if !is_visible || workspace.page::<SecondBrainPage>().is_some() {
        return;
    }

    let id = agent_write_toast_id(&write.id);
    let toast = if write.status == AgentWriteStatus::Saved {
        let text = match &write.change {
            second_brain::AgentChange::Add { text } => text.as_str(),
            second_brain::AgentChange::Replace { new_text, .. } => new_text.as_str(),
        };
        let write_id = write.id.clone();
        Toast::new(id, format!("Added to Second Brain: {text}"))
            .on_click("Undo", move |_, cx| {
                SecondBrainStore::global(cx).update(cx, |store, cx| {
                    store.undo(write_id.clone(), cx).detach_and_log_err(cx);
                });
            })
            .autohide()
    } else {
        let message = format!("{} wants to change your Second Brain", write.agent);
        Toast::new(id, message).on_click("Review", |window, cx| {
            window.dispatch_action(Box::new(OpenSecondBrain), cx);
        })
    };
    workspace.show_toast(toast, cx);
}

#[cfg(test)]
mod second_brain_ui_tests;
