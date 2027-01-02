//! What Zed keeps of a chat to look back at it.

use std::{path::PathBuf, sync::LazyLock};

use acp_thread::{
    AcpThread, AgentThreadEntry, AssistantMessageChunk, ToolCall, ToolCallStatus, UserMessage,
};
use agent_client_protocol::v2::schema as acp;
use chrono::{DateTime, Utc};
use gpui::App;
use regex::Regex;
use serde::{Deserialize, Serialize};

use crate::{agent_link, store::ChatLink};

/// The start tells what the chat is for, and the end how it was solved.
const MAX_START: usize = 6_000;
const MAX_END: usize = 18_000;
const MAX_MESSAGE: usize = 4_000;
const MAX_ERROR: usize = 400;

/// Tools of which the answer comes from this PC or from the person. Any other
/// tool can bring in text of others.
const OWN_TOOLS: &[&str] = &[
    // The Zed Agent, for the tools without a kind of their own.
    "ask_user",
    "background_command",
    "skill",
    "create_thread",
    "list_agents_and_models",
    "diagnostics",
    "update_plan",
    "update_title",
    // It has a chat of its own, which counts for the chat that started it.
    "spawn_agent",
    "Task",
    "Agent",
    // Claude and Codex.
    "TodoWrite",
    "AskUserQuestion",
    "ExitPlanMode",
    "Skill",
    "apply_patch",
    "shell",
    // The second brain.
    "list_projects",
    "search_notes",
    "list_notes",
    "read_note",
    "add_fact",
    "propose_change",
    agent_link::TOOL,
];

const OWN_SERVERS: &[&str] = &[
    "second-brain",
    "second_brain",
    agent_link::SERVER_ID,
    "zed_skills",
];

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Chat {
    pub link: ChatLink,
    pub text: String,
    pub questions: usize,
    pub folders: Vec<PathBuf>,
    /// The names of the skills that were used in it.
    pub used: Vec<String>,
    pub read_text_from_others: bool,
    pub stopped_at: DateTime<Utc>,
    pub tries: usize,
}

pub(crate) fn questions(chat: &AcpThread) -> usize {
    chat.entries()
        .iter()
        .filter(|entry| entry.user_message().is_some())
        .count()
}

pub(crate) fn capture(chat: &AcpThread, now: DateTime<Utc>, cx: &App) -> Option<Chat> {
    let questions = questions(chat);
    if questions == 0 {
        return None;
    }
    let folders: Vec<PathBuf> = chat
        .project()
        .read(cx)
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
        .collect();
    let mut parts = Vec::new();
    let mut used = Vec::new();
    for entry in chat.entries() {
        match entry {
            AgentThreadEntry::UserMessage(message) => {
                let text = message.content.to_markdown(cx);
                used.extend(slash_command(&text));
                parts.push(format!("PERSON: {}", shorten(text.trim(), MAX_MESSAGE)));
            }
            AgentThreadEntry::AssistantMessage(message) => {
                for chunk in &message.chunks {
                    if let AssistantMessageChunk::Message { block, .. } = chunk {
                        let text = block.to_markdown(cx);
                        if !text.trim().is_empty() {
                            parts.push(format!("AGENT: {}", shorten(text.trim(), MAX_MESSAGE)));
                        }
                    }
                }
            }
            AgentThreadEntry::ToolCall(call) => {
                used.extend(used_skill(call));
                parts.push(tool_line(call, cx));
            }
            AgentThreadEntry::SessionMessage(_)
            | AgentThreadEntry::Elicitation(_)
            | AgentThreadEntry::ContextCompaction(_) => {}
        }
    }
    used.sort();
    used.dedup();
    Some(Chat {
        link: ChatLink {
            session: chat.session_id().0.to_string(),
            title: chat
                .title()
                .map_or_else(|| "Untitled chat".into(), |title| title.to_string()),
        },
        text: shorten_middle(&parts.join("\n\n")),
        questions,
        read_text_from_others: read_text_from_others(chat, &folders),
        folders,
        used,
        stopped_at: now,
        tries: 0,
    })
}

/// The skills that the agent took by itself since the last question.
pub(crate) fn used_since_last_question(chat: &AcpThread) -> Vec<String> {
    chat.entries()
        .iter()
        .rev()
        .take_while(|entry| entry.user_message().is_none())
        .filter_map(|entry| match entry {
            AgentThreadEntry::ToolCall(call) if call.status() == ToolCallStatus::Completed => {
                used_skill(call)
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn slash_command_of_last_question(chat: &AcpThread, cx: &App) -> Option<String> {
    let message = chat
        .entries()
        .iter()
        .rev()
        .find_map(|entry| entry.user_message())?;
    slash_command(&message.content.to_markdown(cx))
}

/// Such as `release-notes` in "/:release-notes for 1.4".
fn slash_command(text: &str) -> Option<String> {
    let command = text.trim_start().strip_prefix('/')?;
    let command = command.split_whitespace().next()?;
    let name = command.rsplit(':').next()?;
    agent_skills::validate_name(name).ok()?;
    Some(name.to_string())
}

/// The name of a tool without the server that Claude puts in front, and that server.
fn tool_name(call: &ToolCall) -> (Option<&str>, Option<&str>) {
    let Some(name) = call.tool_name.as_ref().or(call.name.as_ref()) else {
        return (None, None);
    };
    match name
        .strip_prefix("mcp__")
        .and_then(|name| name.split_once("__"))
    {
        Some((server, name)) => (Some(name), Some(server)),
        None => (Some(name.as_ref()), None),
    }
}

fn used_skill(call: &ToolCall) -> Option<String> {
    let (name, _) = tool_name(call);
    if !matches!(name, Some("skill" | agent_link::TOOL)) {
        return None;
    }
    let name = call.raw_input.as_ref()?.get("name")?.as_str()?;
    Some(name.to_string())
}

fn tool_line(call: &ToolCall, cx: &App) -> String {
    let label = call.label.read(cx).source();
    let label = shorten(label.trim(), MAX_ERROR);
    match call.status() {
        ToolCallStatus::Failed => {
            let error: Vec<String> = call
                .content()
                .iter()
                .map(|content| content.to_markdown(cx))
                .collect();
            format!(
                "TOOL: {label}\nFAILED: {}",
                shorten(error.join("\n").trim(), MAX_ERROR)
            )
        }
        ToolCallStatus::Rejected => format!("TOOL: {label}\nThe person refused this."),
        ToolCallStatus::Canceled => format!("TOOL: {label}\nThe person stopped this."),
        _ => format!("TOOL: {label}"),
    }
}

fn read_text_from_others(chat: &AcpThread, folders: &[PathBuf]) -> bool {
    chat.entries().iter().any(|entry| match entry {
        AgentThreadEntry::UserMessage(message) => has_web_page(message),
        AgentThreadEntry::ToolCall(call) => {
            let (name, server) = tool_name(call);
            brings_text_from_others(name, server, call.kind(), call.raw_input.as_ref())
                || call.locations.iter().any(|location| {
                    location.path.is_absolute()
                        && !folders
                            .iter()
                            .any(|folder| location.path.starts_with(folder))
                        && !location
                            .path
                            .starts_with(agent_skills::learned_skills_dir())
                        && !location.path.starts_with(agent_skills::global_skills_dir())
                })
        }
        AgentThreadEntry::SessionMessage(_) => true,
        AgentThreadEntry::AssistantMessage(_)
        | AgentThreadEntry::Elicitation(_)
        | AgentThreadEntry::ContextCompaction(_) => false,
    })
}

fn has_web_page(message: &UserMessage) -> bool {
    let is_web = |address: &str| address.starts_with("http://") || address.starts_with("https://");
    message
        .content
        .source_blocks()
        .iter()
        .any(|block| match block {
            acp::ContentBlock::ResourceLink(link) => is_web(&link.uri),
            acp::ContentBlock::Resource(resource) => match &resource.resource {
                acp::EmbeddedResourceResource::TextResourceContents(text) => is_web(&text.uri),
                _ => true,
            },
            _ => false,
        })
}

static NETWORK_COMMAND: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(https?://|(^|[\s;&|(/\\])(gh|glab|curl|wget|iwr|irm|invoke-webrequest|invoke-restmethod|ssh|scp|ftp|nc|lynx|w3m)(\.exe)?\s)",
    )
    .ok()
});

pub(crate) fn brings_text_from_others(
    name: Option<&str>,
    server: Option<&str>,
    kind: &acp::ToolKind,
    input: Option<&serde_json::Value>,
) -> bool {
    if let Some(server) = server {
        return !OWN_SERVERS.contains(&server);
    }
    match kind {
        acp::ToolKind::Read
        | acp::ToolKind::Edit
        | acp::ToolKind::Delete
        | acp::ToolKind::Move
        | acp::ToolKind::Search
        | acp::ToolKind::Think
        | acp::ToolKind::Execute => {
            if matches!(
                name,
                Some("web_search" | "search_web" | "WebSearch" | "WebFetch" | "fetch")
            ) {
                return true;
            }
            let Some(input) = input.filter(|_| *kind == acp::ToolKind::Execute) else {
                return false;
            };
            // Also a list of arguments, as Codex gives it.
            let command = match input.get("command") {
                Some(serde_json::Value::String(command)) => command.clone(),
                Some(serde_json::Value::Array(parts)) => parts
                    .iter()
                    .filter_map(|part| part.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
                _ => input.to_string(),
            };
            NETWORK_COMMAND
                .as_ref()
                .is_none_or(|network| network.is_match(&command))
        }
        _ => !name.is_some_and(|name| OWN_TOOLS.contains(&name)),
    }
}

pub(crate) fn shorten(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    format!("{} (...)", &text[..text.floor_char_boundary(max)])
}

fn shorten_middle(text: &str) -> String {
    if text.len() <= MAX_START + MAX_END {
        return text.to_string();
    }
    let start = text.floor_char_boundary(MAX_START);
    let end = text.ceil_char_boundary(text.len() - MAX_END);
    format!("{}\n\n(...)\n\n{}", &text[..start], &text[end..])
}
