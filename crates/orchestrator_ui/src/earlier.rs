//! Chats that were a coordinator before, and empty ones that are left of it.

use std::{path::Path, sync::Arc};

use agent::{ThreadStore, ZED_AGENT_ID};
use agent_client_protocol::v2::schema as acp;
use agent_ui::{
    draft_prompt_store,
    thread_metadata_store::{ThreadMetadata, ThreadMetadataStore},
};
use anyhow::{Context as _, Result};
use gpui::{App, AsyncApp, Context, Entity, WeakEntity};
use orchestrator::Chat;
use util::ResultExt as _;

use crate::{coordinator::TITLE, manager::Orchestrator};

const EARLIER: &str = "Earlier Coordinator";
const TIDIED_NOTE: &str = "tidied_coordinators";
/// When Zed starts, it lists saved chats that it does not know yet. An empty one that
/// is removed while that happens would stay in the list.
const AFTER_START: std::time::Duration = std::time::Duration::from_secs(20);

fn is_named_coordinator(chat: &ThreadMetadata) -> bool {
    chat.agent_id.as_ref() == ZED_AGENT_ID.as_ref()
        && chat.remote_connection.is_none()
        && chat.title().as_deref() == Some(TITLE)
}

/// Another chat is the coordinator now, and two with one name are confusing.
pub(crate) fn name(chat: &Chat, cx: &mut App) {
    let Some(store) = ThreadMetadataStore::try_global(cx) else {
        return;
    };
    store.update(cx, |store, cx| {
        let chat = store
            .entry_by_session(&acp::SessionId::new(chat.session.clone()))
            .filter(|chat| is_named_coordinator(chat))
            .map(|chat| chat.thread_id);
        if let Some(chat) = chat {
            store.set_title_override(chat, EARLIER.into(), cx);
        }
    });
}

/// Removes coordinators of this project to which nothing was ever sent. Returns what
/// the person typed in them, the newest first.
pub(crate) fn take_unsent(folders: &[Arc<Path>], cx: &mut App) -> Option<Vec<acp::ContentBlock>> {
    let store = ThreadMetadataStore::try_global(cx)?;
    let mut empty: Vec<_> = store
        .read(cx)
        .entries()
        .filter(|chat| chat.is_draft() && is_named_coordinator(chat))
        .filter(|chat| {
            let paths = chat.folder_paths().paths();
            paths.len() == folders.len()
                && folders
                    .iter()
                    .all(|folder| paths.iter().any(|path| path.as_path() == folder.as_ref()))
        })
        .map(|chat| (chat.updated_at, chat.thread_id))
        .collect();
    empty.sort_by_key(|(updated_at, _)| std::cmp::Reverse(*updated_at));
    let mut typed = Vec::new();
    for (_, thread) in &empty {
        let Some(blocks) =
            draft_prompt_store::read(*thread, cx).filter(|blocks| !blocks.is_empty())
        else {
            continue;
        };
        if !typed.is_empty() {
            typed.push(acp::ContentBlock::Text(acp::TextContent::new("\n\n")));
        }
        typed.extend(blocks);
    }
    store.update(cx, |store, cx| {
        for (_, thread) in empty {
            store.delete(thread, cx);
        }
    });
    (!typed.is_empty()).then_some(typed)
}

/// Earlier versions saved a coordinator without messages, and each start of Zed put it
/// between the chats again. Opening it made it disappear. This cleans up once.
pub(crate) fn tidy(cx: &mut Context<Orchestrator>) {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(AFTER_START).await;
        try_to_tidy(&this, cx).await.log_err();
    })
    .detach();
}

pub(crate) async fn try_to_tidy(
    orchestrator: &WeakEntity<Orchestrator>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let is_tidy = orchestrator.read_with(cx, |orchestrator, _| {
        orchestrator.queue.note::<bool>(TIDIED_NOTE)
    })??;
    let stores = cx.update(|cx| {
        Some((
            ThreadMetadataStore::try_global(cx)?,
            ThreadStore::try_global(cx)?,
        ))
    });
    let Some((chats, saved)) = stores.filter(|_| is_tidy != Some(true)) else {
        return Ok(());
    };
    chats.read_with(cx, |chats, _| chats.reload_task()).await;
    saved.read_with(cx, |saved, _| saved.reload_task()).await;

    let sessions: Vec<acp::SessionId> = saved.read_with(cx, |saved, _| {
        saved
            .entries()
            .filter(|chat| chat.title.as_ref() == TITLE)
            .map(|chat| chat.id)
            .collect()
    });
    for session in sessions {
        remove_when_empty(session, &chats, &saved, cx).await?;
    }
    orchestrator.update(cx, |orchestrator, cx| {
        let store = chats.read(cx);
        let earlier: Vec<Chat> = store
            .entries()
            .filter(|chat| is_named_coordinator(chat))
            .filter_map(|chat| {
                Some(Chat {
                    agent: chat.agent_id.to_string(),
                    session: chat.session_id.as_ref()?.0.to_string(),
                })
            })
            .filter(|chat| !orchestrator.is_coordinator(chat))
            .collect();
        for chat in earlier {
            name(&chat, cx);
        }
        orchestrator.queue.set_note(TIDIED_NOTE, &true)
    })?
}

async fn remove_when_empty(
    session: acp::SessionId,
    chats: &Entity<ThreadMetadataStore>,
    saved: &Entity<ThreadStore>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let chat = saved
        .update(cx, |saved, cx| saved.load_thread(session.clone(), cx))
        .await
        .context("reading an old coordinator")?;
    let is_empty = chat.is_some_and(|chat| chat.messages.is_empty());
    if !is_empty {
        return Ok(());
    }
    saved
        .update(cx, |saved, cx| saved.delete_thread(session.clone(), cx))
        .await?;
    chats.update(cx, |chats, cx| {
        let chat = chats.entry_by_session(&session).map(|chat| chat.thread_id);
        if let Some(chat) = chat {
            chats.delete(chat, cx);
        }
    });
    Ok(())
}
