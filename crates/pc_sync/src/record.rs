//! A project or a chat as it goes to the other PC.

use std::io::Read as _;

use agent_ui::ThreadId;
use anyhow::{Context as _, Result};
use chrono::{DateTime, Utc};
use pc_link::PcKind;
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sha2::{Digest as _, Sha256};

use crate::{
    projects::ProjectFolder,
    session_files::{FileAgent, SessionContent},
};

const MAX_UNPACKED: u64 = 1024 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Item {
    Project(Vec<ProjectFolder>),
    Chat(Box<Chat>),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Chat {
    pub thread_id: ThreadId,
    pub session_id: String,
    pub agent_id: String,
    pub title: Option<String>,
    pub title_override: Option<String>,
    pub updated_at: DateTime<Utc>,
    pub created_at: Option<DateTime<Utc>>,
    pub interacted_at: Option<DateTime<Utc>>,
    pub is_archived: bool,
    pub project: Vec<ProjectFolder>,
    /// The PC on which it runs.
    pub place: PcKind,
    pub content: Content,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum Content {
    /// Zed's own agent: the chat first, then what its subagents did.
    Zed(Vec<ZedThread>),
    Files(SessionContent),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ZedThread {
    pub session_id: String,
    pub thread: serde_json::Value,
}

impl ZedThread {
    fn message_hashes(&self) -> Vec<String> {
        self.thread
            .get("messages")
            .and_then(|messages| messages.as_array())
            .into_iter()
            .flatten()
            .map(|message| hash_text(&message.to_string()))
            .collect()
    }
}

/// Something that was said in a chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChatLine {
    pub from: &'static str,
    pub text: String,
}

/// The text of a message, without tool calls and what agents add to it.
fn said(content: &serde_json::Value) -> String {
    if let Some(text) = content.as_str() {
        return text.trim().to_string();
    }
    let texts: Vec<_> = content
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|part| part.get("Text").or_else(|| part.get("text"))?.as_str())
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .collect();
    texts.join("\n\n")
}

impl Item {
    pub fn hash(&self) -> String {
        match self {
            Self::Project(_) => "1".into(),
            Self::Chat(chat) => chat.hash(),
        }
    }

    pub fn message_hashes(&self) -> Vec<String> {
        match self {
            Self::Project(_) => Vec::new(),
            Self::Chat(chat) => chat.content.message_hashes(),
        }
    }
}

impl Chat {
    /// Only covers what someone would call a change: the messages, the name and
    /// whether it is archived. Opening a chat changes other things in it.
    pub fn hash(&self) -> String {
        let title = self.title_override.as_ref().or(self.title.as_ref());
        let subagents = match &self.content {
            Content::Zed(threads) => threads
                .iter()
                .skip(1)
                .flat_map(|thread| thread.message_hashes())
                .collect(),
            Content::Files(_) => Vec::new(),
        };
        let parts = (
            title,
            self.is_archived,
            self.content.message_hashes(),
            subagents,
        );
        hash_text(&serde_json::json!(parts).to_string())
    }

    pub fn lines(&self) -> Vec<ChatLine> {
        const YOU: &str = "You";
        let line = |from, content: Option<&serde_json::Value>| {
            let text = said(content?);
            // Agents put their own instructions between tags in your messages.
            let is_added = from == YOU && text.starts_with('<');
            (!text.is_empty() && !is_added).then_some(ChatLine { from, text })
        };
        match &self.content {
            Content::Zed(threads) => threads
                .first()
                .and_then(|thread| thread.thread.get("messages")?.as_array())
                .into_iter()
                .flatten()
                .filter_map(|message| match message.get("User") {
                    Some(message) => line(YOU, message.get("content")),
                    None => line("Zed Agent", message.get("Agent")?.get("content")),
                })
                .collect(),
            Content::Files(content) => content
                .main
                .text
                .lines()
                .filter_map(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                .filter_map(|message| {
                    let (agent, message) = match content.agent {
                        FileAgent::Claude => ("Claude", message.get("message")?),
                        FileAgent::Codex => ("Codex", message.get("payload")?),
                    };
                    let from = match message.get("role")?.as_str()? {
                        "user" => YOU,
                        "assistant" => agent,
                        _ => return None,
                    };
                    line(from, message.get("content"))
                })
                .collect(),
        }
    }

    /// The same chat as a new one, for when both PCs went on with it.
    pub fn into_copy(mut self, name_suffix: &str) -> Self {
        let session_id = uuid::Uuid::new_v4().to_string();
        self.content = match self.content {
            Content::Zed(mut threads) => {
                threads.truncate(1);
                for thread in &mut threads {
                    thread.session_id = session_id.clone();
                }
                Content::Zed(threads)
            }
            Content::Files(content) => {
                Content::Files(content.with_new_session(&self.session_id, &session_id))
            }
        };
        let title = self
            .title_override
            .take()
            .or(self.title.take())
            .unwrap_or_else(|| "New Agent Thread".into());
        let title = format!("{title} ({name_suffix})");
        if let Content::Zed(threads) = &mut self.content {
            for thread in threads {
                if let Some(old) = thread.thread.get_mut("title") {
                    *old = title.clone().into();
                }
            }
        }
        self.title = Some(title.clone());
        self.title_override = Some(title);
        self.session_id = session_id;
        self.thread_id = ThreadId::new();
        self
    }
}

impl Content {
    pub fn message_hashes(&self) -> Vec<String> {
        match self {
            Self::Zed(threads) => threads
                .first()
                .map(ZedThread::message_hashes)
                .unwrap_or_default(),
            Self::Files(content) => content.message_hashes(),
        }
    }
}

pub fn hash_text(text: &str) -> String {
    let hash = Sha256::digest(text.as_bytes());
    hex::encode(hash.get(..16).unwrap_or_default())
}

pub fn pack(value: &impl Serialize) -> Result<Vec<u8>> {
    Ok(zstd::encode_all(&serde_json::to_vec(value)?[..], 3)?)
}

pub fn unpack<T: DeserializeOwned>(bytes: &[u8]) -> Result<T> {
    let mut text = Vec::new();
    zstd::Decoder::new(bytes)?
        .take(MAX_UNPACKED)
        .read_to_end(&mut text)?;
    serde_json::from_slice(&text).context("the other PC sent something unreadable")
}
