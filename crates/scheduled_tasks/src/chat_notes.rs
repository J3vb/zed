//! What a chat shows when a scheduled task made it.

use acp_thread::{AcpThread, AgentThreadEntry};
use agent_client_protocol::v2::schema as acp;
use agent_ui::{
    Agent, AgentPanel, AgentThreadSource, ConversationView,
    thread_metadata_store::{ThreadMetadata, ThreadMetadataStore},
};
use anyhow::{Context as _, Result};
use gpui::{AnyElement, App, Entity, SharedString, Task as Job, WeakEntity, Window, prelude::*};
use my_pcs_ui::{card, note, side_button};
use ui::{Callout, Severity, prelude::*};
use workspace::MultiWorkspace;

use crate::{ScheduledTasks, store::Run, texts};

pub(crate) fn init(cx: &mut App) {
    agent_ui::add_chat_banner(banner, cx);
    agent_ui::set_chat_start_note(start_note, cx);
    agent_ui::set_profile_note(may_note, cx);
}

fn run_of<'a>(chat: &Entity<AcpThread>, cx: &'a App) -> Option<&'a Run> {
    let session = chat.read(cx).session_id().0.clone();
    cx.try_global::<crate::GlobalScheduledTasks>()?
        .0
        .read(cx)
        .run_of_session(&session)
}

/// Between the prompt and the answer.
fn start_note(chat: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let run = run_of(chat, cx)?;
    let now = ScheduledTasks::global(cx)?.read(cx).now(cx);
    Some(
        v_flex()
            .px_5()
            .py_2()
            .gap_2()
            .child(note(texts::chat_line(run, now)))
            .children(texts::chat_catch_up(run).map(|text| card(cx).p_3().child(Label::new(text))))
            .into_any_element(),
    )
}

fn banner(
    _: &WeakEntity<ConversationView>,
    chat: &Entity<AcpThread>,
    cx: &App,
) -> Option<AnyElement> {
    let run = run_of(chat, cx)?;
    let text = texts::not_included(&run.not_included)?;
    // After another question this is about something of long ago.
    let questions = chat
        .read(cx)
        .entries()
        .iter()
        .filter(|entry| matches!(entry, AgentThreadEntry::UserMessage(_)))
        .count();
    if questions > 1 {
        return None;
    }
    let this_pc = ScheduledTasks::global(cx)?.read(cx).this_pc(cx);
    let are_here = run.not_included.iter().any(|files| files.pc == this_pc);
    Some(
        Callout::new()
            .severity(Severity::Warning)
            .icon(IconName::Warning)
            .title(text)
            .when(are_here, |this| {
                this.actions_slot(side_button("show-files", "Show files").on_click(
                    |_, window, cx| {
                        window.dispatch_action(Box::new(zed_actions::git_panel::ToggleFocus), cx);
                    },
                ))
            })
            .into_any_element(),
    )
}

/// In place of the profiles, because the person chose this in the task.
fn may_note(chat: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let run = run_of(chat, cx)?;
    let may = ScheduledTasks::global(cx)?
        .read(cx)
        .store()
        .tasks
        .get(&run.task_id)
        .map(|task| task.may)
        .unwrap_or_default();
    Some(
        h_flex()
            .px_1()
            .gap_1()
            .child(
                Icon::new(IconName::Lock)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .child(note(texts::may(may)))
            .into_any_element(),
    )
}

/// The second line of the chat in the list of chats, while it is working.
pub fn thread_line(
    chat: &ThreadMetadata,
    is_running: bool,
    cx: &App,
) -> Option<(SharedString, Color)> {
    let run = run_of_metadata(chat, cx)?;
    is_running.then(|| {
        (
            format!("{}, working", run.pc.label()).into(),
            my_pcs_ui::working_color(cx),
        )
    })
}

pub fn thread_icon(chat: &ThreadMetadata, cx: &App) -> Option<IconName> {
    run_of_metadata(chat, cx).map(|_| IconName::Clock)
}

fn run_of_metadata<'a>(chat: &ThreadMetadata, cx: &'a App) -> Option<&'a Run> {
    cx.try_global::<crate::GlobalScheduledTasks>()?
        .0
        .read(cx)
        .run_of_session(&chat.session_id.as_ref()?.0)
}

/// Opens a chat that this PC knows, with its project.
pub fn open_chat(session: String, window: &mut Window, cx: &mut App) -> Job<Result<()>> {
    let metadata = ThreadMetadataStore::try_global(cx).and_then(|store| {
        store
            .read(cx)
            .entry_by_session(&acp::SessionId::new(session))
            .cloned()
    });
    window.spawn(cx, async move |cx| {
        let metadata = metadata.context("this chat is not on this PC yet")?;
        let (panel, window) = task_chats::panel_for(metadata.folder_paths().clone(), cx).await?;
        let window = window
            .downcast::<MultiWorkspace>()
            .context("the project did not open")?;
        window.update(cx, |multi_workspace, window, cx| {
            let workspace = multi_workspace
                .workspaces()
                .find(|workspace| {
                    workspace.read(cx).panel::<AgentPanel>(cx).as_ref() == Some(&panel)
                })
                .cloned()
                .context("the project did not open")?;
            window.activate_window();
            multi_workspace.activate(workspace.clone(), None, window, cx);
            workspace.update(cx, |workspace, cx| workspace.close_page(window, cx));
            panel.update(cx, |panel, cx| {
                panel.load_agent_thread(
                    Agent::from(metadata.agent_id.clone()),
                    metadata.thread_id,
                    Some(metadata.folder_paths().clone()),
                    metadata.title.clone(),
                    true,
                    AgentThreadSource::AgentPanel,
                    window,
                    cx,
                );
            });
            workspace.update(cx, |workspace, cx| {
                workspace.focus_panel::<AgentPanel>(window, cx);
            });
            anyhow::Ok(())
        })?
    })
}
