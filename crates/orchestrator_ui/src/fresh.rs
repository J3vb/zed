//! A new chat for the coordinator, that knows what was decided in the old one.

use std::path::PathBuf;

use acp_thread::{AcpThread, AgentThreadEntry, AssistantMessageChunk};
use agent_settings::AgentSettings;
use agent_ui::{ConversationView, thread_metadata_store::ThreadMetadataStore};
use anyhow::{Context as _, Result, ensure};
use futures::StreamExt as _;
use gpui::{App, AsyncApp, AsyncWindowContext, Entity};
use language_model::{
    LanguageModel, LanguageModelRegistry, LanguageModelRequest, LanguageModelRequestMessage, Role,
};
use project::AgentId;
use util::{ResultExt as _, path_list::PathList};

use crate::{
    coordinator::{self, TITLE},
    manager::Orchestrator,
    open,
};

/// A long chat is often the reason to start again, so all of it may not fit.
const LONGEST_CHAT: usize = 200 * 1024;
const LEFT_OUT: &str = "\n\n[The middle of the chat is left out]\n\n";

const SUMMARIZE: &str = "\
This is a chat between a person and the coordinator of a software project, who gives work to other \
agents. The coordinator starts a new chat and only knows what you write now. Write a summary of at \
most 300 words, in the language of the person:
- what the person wants to reach, and how they want the work done
- what was decided, and why
- what is still open
Leave out how the work of each task went: the coordinator can look that up. Write only the summary.";

fn what_was_said(thread: &AcpThread, cx: &App) -> String {
    let mut text = String::new();
    for entry in thread.entries() {
        match entry {
            AgentThreadEntry::UserMessage(message) => {
                text.push_str("Person: ");
                text.push_str(&message.content.to_markdown(cx));
                text.push_str("\n\n");
            }
            AgentThreadEntry::AssistantMessage(message) => {
                for chunk in &message.chunks {
                    if let AssistantMessageChunk::Message { block, .. } = chunk {
                        text.push_str("Coordinator: ");
                        text.push_str(&block.to_markdown(cx));
                        text.push_str("\n\n");
                    }
                }
            }
            _ => {}
        }
    }
    text
}

/// Keeps most of the end, because that is what the person wants now.
fn shorten(text: String, longest: usize) -> String {
    if text.len() <= longest {
        return text;
    }
    let head = text.floor_char_boundary(longest / 4);
    let tail = text.ceil_char_boundary(text.len() - (longest - longest / 4));
    format!("{}{LEFT_OUT}{}", &text[..head], &text[tail..])
}

pub(crate) async fn summarize(
    thread: &Entity<AcpThread>,
    model: LanguageModel,
    cx: &mut AsyncApp,
) -> Result<String> {
    let (provider, request) = cx.update(|cx| {
        let provider = LanguageModelRegistry::read_global(cx).provider_for_model(&model)?;
        // A token is mostly more than 2 bytes, and the summary has to fit too.
        let longest = usize::try_from(model.max_token_count())
            .unwrap_or(usize::MAX)
            .min(LONGEST_CHAT);
        let chat = shorten(what_was_said(thread.read(cx), cx), longest);
        anyhow::Ok((
            provider,
            LanguageModelRequest {
                messages: vec![LanguageModelRequestMessage {
                    role: Role::User,
                    content: vec![format!("{SUMMARIZE}\n\n<chat>\n{chat}</chat>").into()],
                    cache: false,
                    reasoning_details: None,
                }],
                temperature: AgentSettings::temperature_for_model(&model, cx),
                ..LanguageModelRequest::default()
            },
        ))
    })?;
    let mut answer = provider.stream_completion_text(&model, request, cx).await?;
    let mut summary = String::new();
    while let Some(text) = answer.stream.next().await {
        summary.push_str(&text?);
    }
    let summary = summary.trim();
    ensure!(!summary.is_empty(), "The model wrote no summary");
    Ok(summary.to_string())
}

/// Puts a new chat in the place of the coordinator of this project.
pub(crate) async fn start(
    orchestrator: &Entity<Orchestrator>,
    project: &str,
    folder: PathBuf,
    old: &Entity<ConversationView>,
    summary: Option<String>,
    cx: &mut AsyncWindowContext,
) -> Result<()> {
    let workspace = cx
        .update(|window, cx| open::open_folder(PathList::new(&[folder]), window, cx))?
        .await?;
    let (chat, thread_id, panel) = coordinator::make(project, &workspace, orchestrator, cx).await?;
    orchestrator.update(cx, |orchestrator, cx| {
        orchestrator
            .new_coordinators
            .insert(project.to_string(), (thread_id, panel.downgrade()));
        orchestrator.replace_coordinator(project, chat.clone(), cx)
    })?;
    cx.update(|_, cx| leave(old, cx))?;
    coordinator::show(&workspace, &panel, thread_id, cx)?;
    let Some(summary) = summary else {
        return Ok(());
    };
    let view = panel
        .read_with(cx, |panel, cx| {
            panel.conversation_view_for_id(&thread_id, cx).cloned()
        })
        .context("the new chat is closed")?;
    let thread = task_chats::opened(&view, cx).await?;
    let message = format!(
        "We go on in a new chat. This is what you have to know from the old one:\n\n{summary}\n\n\
         Your tasks are still there. Do not start anything now: tell me in one sentence that you \
         are ready."
    );
    let sending = thread.update(cx, |thread, cx| thread.send(vec![message.into()], cx));
    cx.spawn(async move |_| {
        sending.await.log_err();
    })
    .detach();
    Ok(())
}

/// The old chat is a normal one from now on, between the other chats.
fn leave(old: &Entity<ConversationView>, cx: &mut App) {
    if let Some(native) = old.read(cx).as_native_thread(cx) {
        native.update(cx, |native, cx| native.remove_role(cx));
    }
    let Some(thread) = old.read(cx).root_thread(cx) else {
        return;
    };
    let session = thread.read(cx).session_id().clone();
    let agent = AgentId::new(agent::ZED_AGENT_ID.to_string());
    let Some(store) = ThreadMetadataStore::try_global(cx) else {
        return;
    };
    store.update(cx, |store, cx| {
        let thread = store
            .entry_by_session(&session)
            .filter(|entry| entry.agent_id == agent)
            .map(|entry| entry.thread_id);
        if let Some(thread) = thread {
            let until = chrono::Local::now().format("%-d %b %H:%M");
            store.set_title_override(thread, format!("{TITLE} until {until}").into(), cx);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_shorten_keeps_both_ends() {
        assert_eq!(shorten("short".into(), 10), "short");
        let long = format!("{}{}", "a".repeat(100), "é".repeat(100));
        let short = shorten(long, 40);
        assert_eq!(
            short,
            format!("{}{LEFT_OUT}{}", "a".repeat(10), "é".repeat(15))
        );
    }
}
