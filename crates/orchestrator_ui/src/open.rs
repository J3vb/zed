//! Brings a chat of the orchestrator on the screen.

use agent_client_protocol::v2::schema as acp;
use agent_ui::{Agent, AgentPanel, AgentThreadSource, thread_metadata_store::ThreadMetadataStore};
use anyhow::{Context as _, Result};
use gpui::{App, Task, WeakEntity, Window};
use orchestrator::Chat;
use util::path_list::PathList;
use workspace::{MultiWorkspace, OpenMode, Workspace, notifications::NotifyTaskExt as _};

/// Whether this PC has the chat, which can take a moment for one from the other PC.
pub(crate) fn is_here(chat: &Chat, cx: &App) -> bool {
    ThreadMetadataStore::try_global(cx).is_some_and(|store| {
        store
            .read(cx)
            .entry_by_session(&acp::SessionId::new(chat.session.clone()))
            .is_some()
    })
}

pub(crate) fn open_chat(
    chat: &Chat,
    workspace: WeakEntity<Workspace>,
    window: &mut Window,
    cx: &mut App,
) {
    show(chat, window, cx).detach_and_notify_err(workspace, window, cx);
}

pub(crate) fn show(chat: &Chat, window: &mut Window, cx: &mut App) -> Task<Result<()>> {
    let metadata = ThreadMetadataStore::try_global(cx)
        .and_then(|store| {
            store
                .read(cx)
                .entry_by_session(&acp::SessionId::new(chat.session.clone()))
                .cloned()
        })
        .context("This chat is not on this PC yet");
    let metadata = match metadata {
        Ok(metadata) => metadata,
        Err(error) => return Task::ready(Err(error)),
    };
    let opening = open_folder(metadata.folder_paths().clone(), window, cx);
    window.spawn(cx, async move |cx| {
        let workspace = opening.await?;
        workspace.update_in(cx, |workspace, window, cx| {
            let panel = workspace
                .panel::<AgentPanel>(cx)
                .context("The chat panel is still loading")?;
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
            workspace.focus_panel::<AgentPanel>(window, cx);
            Ok(())
        })?
    })
}

pub(crate) fn open_folder(
    folders: PathList,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<gpui::Entity<Workspace>>> {
    let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() else {
        return Task::ready(Err(anyhow::anyhow!("This window has no projects")));
    };
    multi_workspace.update(cx, |multi_workspace, cx| {
        multi_workspace.find_or_create_workspace(
            folders,
            None,
            None,
            |_, _, _| Task::ready(Ok(None)),
            None,
            OpenMode::Activate,
            None,
            window,
            cx,
        )
    })
}
