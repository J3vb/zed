use super::{AgentThreadEntry, ClientUserMessageId, MessageContent, StreamingTextTarget, content};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use itertools::Itertools;
use language::LanguageRegistry;
use std::sync::Arc;
use ui::App;
use util::paths::PathStyle;

#[derive(Debug)]
pub struct UserMessage {
    pub identity: MessageIdentity,
    pub meta: Option<acp_v2::Meta>,
    pub client_id: Option<ClientUserMessageId>,
    pub is_optimistic: bool,
    pub content: MessageContent,
    pub indented: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RewindTarget {
    Native(ClientUserMessageId),
    Cursor(acp_v2::CursorId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MessageIdentity {
    /// Legacy IDs delimit adjacent chunks; they do not identify a global upsert target.
    Legacy(Option<acp_v1::MessageId>),
    /// Identifies an upsert target within its message kind, retaining its transcript position.
    Keyed(acp_v2::MessageId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MessageKind {
    User,
    Assistant,
    Thought,
    Session,
}

impl UserMessage {
    pub fn can_edit_content(&self) -> bool {
        let blocks = self.content.source_blocks();
        !blocks.is_empty() && blocks.iter().all(content::can_convert_to_v1)
    }

    pub(super) fn to_markdown(&self, cx: &App) -> String {
        format!("## User\n\n{}\n\n", self.content.to_markdown(cx))
    }
}

/// A message between this session and another, such as a parent and its subagent. The
/// session that sent it is the outgoing view; the session that received it is the incoming
/// view. Either participant may be unknown.
#[derive(Debug)]
pub struct SessionMessage {
    pub identity: MessageIdentity,
    pub sender_session_id: Option<acp_v2::SessionId>,
    pub recipient_session_id: Option<acp_v2::SessionId>,
    /// On an incoming view, the ID of the outgoing view in the sender's transcript.
    pub sender_message_id: Option<acp_v2::MessageId>,
    /// On an outgoing view, the ID of the incoming view in the recipient's transcript.
    pub recipient_message_id: Option<acp_v2::MessageId>,
    pub meta: Option<acp_v2::Meta>,
    pub content: MessageContent,
}

/// Which side of a session message a transcript shows, and the other participant when it
/// is known.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMessageSide<'a> {
    Outgoing {
        recipient: Option<&'a acp_v2::SessionId>,
    },
    Incoming {
        sender: Option<&'a acp_v2::SessionId>,
    },
    Unknown,
}

impl SessionMessage {
    /// The side of this message that the transcript of `own_session_id` shows. That session
    /// is always one participant, so a single known participant that is another session
    /// also tells the direction.
    pub fn side<'a>(&'a self, own_session_id: &acp_v2::SessionId) -> SessionMessageSide<'a> {
        let sender = self.sender_session_id.as_ref();
        let recipient = self.recipient_session_id.as_ref();
        if sender == Some(own_session_id) {
            SessionMessageSide::Outgoing { recipient }
        } else if recipient == Some(own_session_id) || sender.is_some() {
            SessionMessageSide::Incoming { sender }
        } else if recipient.is_some() {
            SessionMessageSide::Outgoing { recipient }
        } else {
            SessionMessageSide::Unknown
        }
    }

    pub(super) fn to_markdown(&self, cx: &App) -> String {
        let heading = match (&self.sender_session_id, &self.recipient_session_id) {
            (Some(sender), Some(recipient)) => {
                format!("## Message from `{sender}` to `{recipient}`")
            }
            (Some(sender), None) => format!("## Message from `{sender}`"),
            (None, Some(recipient)) => format!("## Message to `{recipient}`"),
            (None, None) => "## Session message".to_string(),
        };
        format!("{heading}\n\n{}\n\n", self.content.to_markdown(cx))
    }
}

#[derive(Debug, PartialEq)]
pub struct AssistantMessage {
    pub chunks: Vec<AssistantMessageChunk>,
    pub indented: bool,
    pub is_subagent_output: bool,
}

impl AssistantMessage {
    pub fn to_markdown(&self, cx: &App) -> String {
        format!(
            "## Assistant\n\n{}\n\n",
            self.chunks
                .iter()
                .map(|chunk| chunk.to_markdown(cx))
                .join("\n\n")
        )
    }
}

#[derive(Debug, PartialEq)]
pub enum AssistantMessageChunk {
    Message {
        identity: MessageIdentity,
        meta: Option<acp_v2::Meta>,
        block: MessageContent,
    },
    Thought {
        identity: MessageIdentity,
        meta: Option<acp_v2::Meta>,
        block: MessageContent,
    },
}

impl AssistantMessageChunk {
    pub fn from_str(
        chunk: &str,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) -> Self {
        Self::Message {
            identity: MessageIdentity::Legacy(None),
            meta: None,
            block: MessageContent::new(chunk.into(), language_registry, path_style, cx),
        }
    }

    fn identity(&self) -> &MessageIdentity {
        match self {
            Self::Message { identity, .. } | Self::Thought { identity, .. } => identity,
        }
    }

    fn kind(&self) -> MessageKind {
        match self {
            Self::Message { .. } => MessageKind::Assistant,
            Self::Thought { .. } => MessageKind::Thought,
        }
    }

    pub(super) fn to_markdown(&self, cx: &App) -> String {
        match self {
            Self::Message { block, .. } => block.to_markdown(cx),
            Self::Thought { block, .. } => {
                format!("<thinking>\n{}\n</thinking>", block.to_markdown(cx))
            }
        }
    }
}

pub(super) fn can_merge_message_chunks(
    existing: Option<&acp_v1::MessageId>,
    incoming: Option<&acp_v1::MessageId>,
) -> bool {
    match (existing, incoming) {
        (Some(existing), Some(incoming)) => existing == incoming,
        _ => true,
    }
}

#[derive(Clone, Copy)]
pub(super) enum MessageLocation {
    User {
        entry_index: usize,
    },
    Assistant {
        entry_index: usize,
        chunk_index: usize,
    },
    Session {
        entry_index: usize,
    },
}

impl MessageLocation {
    pub(super) fn find(
        entries: &[AgentThreadEntry],
        kind: MessageKind,
        matches_id: impl Fn(&MessageIdentity) -> bool,
    ) -> Option<Self> {
        entries
            .iter()
            .enumerate()
            .rev()
            .find_map(|(entry_index, entry)| match entry {
                AgentThreadEntry::UserMessage(message)
                    if kind == MessageKind::User && matches_id(&message.identity) =>
                {
                    Some(Self::User { entry_index })
                }
                AgentThreadEntry::SessionMessage(message)
                    if kind == MessageKind::Session && matches_id(&message.identity) =>
                {
                    Some(Self::Session { entry_index })
                }
                AgentThreadEntry::AssistantMessage(message) => message
                    .chunks
                    .iter()
                    .rposition(|chunk| chunk.kind() == kind && matches_id(chunk.identity()))
                    .map(|chunk_index| Self::Assistant {
                        entry_index,
                        chunk_index,
                    }),
                _ => None,
            })
    }

    pub(super) fn entry_index(self) -> usize {
        match self {
            Self::User { entry_index }
            | Self::Assistant { entry_index, .. }
            | Self::Session { entry_index } => entry_index,
        }
    }

    pub(super) fn fields_mut(
        self,
        entries: &mut [AgentThreadEntry],
    ) -> Option<(&mut MessageContent, &mut Option<acp_v2::Meta>)> {
        match (self, entries.get_mut(self.entry_index())?) {
            (Self::User { .. }, AgentThreadEntry::UserMessage(message)) => {
                Some((&mut message.content, &mut message.meta))
            }
            (Self::Assistant { chunk_index, .. }, AgentThreadEntry::AssistantMessage(message)) => {
                match message.chunks.get_mut(chunk_index)? {
                    AssistantMessageChunk::Message { block, meta, .. }
                    | AssistantMessageChunk::Thought { block, meta, .. } => Some((block, meta)),
                }
            }
            (Self::Session { .. }, AgentThreadEntry::SessionMessage(message)) => {
                Some((&mut message.content, &mut message.meta))
            }
            _ => None,
        }
    }

    pub(super) fn is_streaming_target(self, target: &StreamingTextTarget) -> bool {
        matches!(
            self,
            Self::Assistant { entry_index, chunk_index }
                if entry_index == target.entry_index && chunk_index == target.chunk_index
        )
    }
}
