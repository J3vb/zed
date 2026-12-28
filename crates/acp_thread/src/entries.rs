use super::{
    AcpThread, AcpThreadEvent, AssistantMessage, AssistantMessageChunk, Diff, ElicitationEntryId,
    MessageContent, MetadataUpdate, RequestPermissionOutcome, SessionMessage, Terminal, ToolCall,
    ToolCallContent, ToolCallLocation, UserMessage,
};
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema as acp_v2;
use collections::HashSet;
use gpui::{AppContext, Context, Entity};
use language::LanguageRegistry;
use markdown::Markdown;
use project::AgentLocation;
use std::sync::Arc;
use ui::App;
use util::markdown::MarkdownEscaped;

#[derive(Debug)]
pub enum AgentThreadEntry {
    UserMessage(UserMessage),
    AssistantMessage(AssistantMessage),
    SessionMessage(SessionMessage),
    ToolCall(ToolCall),
    Elicitation(ElicitationEntryId),
    ContextCompaction(ContextCompaction),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextCompactionId(pub Arc<str>);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ContextCompactionStatus {
    InProgress,
    Completed,
    Failed,
    Canceled,
    Other(Arc<str>),
}

impl From<acp_v2::CompactionStatus> for ContextCompactionStatus {
    fn from(status: acp_v2::CompactionStatus) -> Self {
        match status {
            acp_v2::CompactionStatus::InProgress => Self::InProgress,
            acp_v2::CompactionStatus::Completed => Self::Completed,
            acp_v2::CompactionStatus::Failed => Self::Failed,
            acp_v2::CompactionStatus::Cancelled => Self::Canceled,
            acp_v2::CompactionStatus::Other(status) => Self::Other(status.into()),
            _ => Self::Other("unknown".into()),
        }
    }
}

/// A point in the thread where the conversation history was compacted to free
/// up room in the model's context window. The summary can be expanded to inspect
/// what the model retained.
#[derive(Debug)]
pub struct ContextCompaction {
    pub id: ContextCompactionId,
    pub status: ContextCompactionStatus,
    pub error: Option<Entity<Markdown>>,
    pub summary: MessageContent,
    pub meta: Option<acp_v2::Meta>,
}

impl ContextCompaction {
    pub fn is_in_progress(&self) -> bool {
        self.status == ContextCompactionStatus::InProgress
    }

    pub(super) fn apply_update(
        &mut self,
        update: acp_v2::CompactionUpdate,
        metadata: MetadataUpdate,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        match update.status {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => self.status = ContextCompactionStatus::InProgress,
            MaybeUndefined::Value(status) => self.status = status.into(),
        }
        match update.summary {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => self.summary = MessageContent::default(),
            MaybeUndefined::Value(blocks) => {
                self.summary = MessageContent::default();
                for block in blocks {
                    self.append_summary(block, language_registry, cx);
                }
            }
        }
        match update.error {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => self.error = None,
            MaybeUndefined::Value(error) => {
                if let Some(markdown) = &self.error {
                    markdown.update(cx, |markdown, cx| markdown.reset(error.into(), cx));
                } else {
                    self.error = Some(cx.new(|cx| Markdown::new_text(error.into(), cx)));
                }
            }
        }
        metadata.apply(&mut self.meta);
    }

    pub(super) fn append_summary(
        &mut self,
        content: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        self.summary
            .append_compaction_summary(content, language_registry, cx);
    }
}

#[derive(Debug)]
pub struct ContextCompactionUpdate {
    pub id: ContextCompactionId,
    pub summary_delta: String,
    pub status: Option<ContextCompactionStatus>,
}

impl AgentThreadEntry {
    pub fn is_indented(&self) -> bool {
        match self {
            Self::UserMessage(message) => message.indented,
            Self::AssistantMessage(message) => message.indented,
            Self::SessionMessage(_) => false,
            Self::ToolCall(_) => false,
            Self::Elicitation(_) => false,
            Self::ContextCompaction(_) => false,
        }
    }

    pub fn has_pending_markdown_render(&self, cx: &App) -> bool {
        let has_pending_render =
            |markdown: &Entity<Markdown>| markdown.read(cx).has_pending_render();
        match self {
            Self::UserMessage(message) => message.content.markdowns().any(has_pending_render),
            Self::AssistantMessage(message) => message.chunks.iter().any(|chunk| {
                let (AssistantMessageChunk::Message { block, .. }
                | AssistantMessageChunk::Thought { block, .. }) = chunk;
                block.markdowns().any(has_pending_render)
            }),
            Self::SessionMessage(message) => message.content.markdowns().any(has_pending_render),
            Self::ToolCall(call) => {
                has_pending_render(&call.label)
                    || call
                        .raw_input_markdown
                        .as_ref()
                        .is_some_and(has_pending_render)
                    || call
                        .content()
                        .iter()
                        .filter_map(ToolCallContent::markdown)
                        .any(has_pending_render)
            }
            Self::ContextCompaction(compaction) => {
                compaction.error.as_ref().is_some_and(has_pending_render)
                    || compaction.summary.markdowns().any(has_pending_render)
            }
            Self::Elicitation(_) => false,
        }
    }

    pub(super) fn images(&self) -> Vec<&Arc<gpui::Image>> {
        match self {
            Self::UserMessage(message) => message.content.images().collect(),
            Self::AssistantMessage(message) => message
                .chunks
                .iter()
                .flat_map(|chunk| {
                    let (AssistantMessageChunk::Message { block, .. }
                    | AssistantMessageChunk::Thought { block, .. }) = chunk;
                    block.images()
                })
                .collect(),
            Self::SessionMessage(message) => message.content.images().collect(),
            Self::ToolCall(call) => call
                .content()
                .iter()
                .filter_map(|content| Some(content.image()?.0))
                .collect(),
            Self::ContextCompaction(compaction) => compaction.summary.images().collect(),
            Self::Elicitation(_) => Vec::new(),
        }
    }

    pub fn to_markdown(&self, cx: &App) -> String {
        match self {
            Self::UserMessage(message) => message.to_markdown(cx),
            Self::AssistantMessage(message) => message.to_markdown(cx),
            Self::SessionMessage(message) => message.to_markdown(cx),
            Self::ToolCall(tool_call) => tool_call.to_markdown(cx),
            Self::Elicitation(_) => "## Input Requested\n\n".to_string(),
            Self::ContextCompaction(compaction) => {
                let status = match &compaction.status {
                    ContextCompactionStatus::InProgress => "In Progress",
                    ContextCompactionStatus::Completed => "Completed",
                    ContextCompactionStatus::Failed => "Failed",
                    ContextCompactionStatus::Canceled => "Canceled",
                    ContextCompactionStatus::Other(status) => status,
                };
                let mut markdown =
                    format!("## Context Compaction ({})\n\n", MarkdownEscaped(status));
                for block in compaction.summary.blocks() {
                    markdown.push_str(block.to_markdown(cx));
                    markdown.push_str("\n\n");
                }
                if let Some(error) = &compaction.error {
                    markdown.push_str("**Error:** ");
                    markdown.push_str(&MarkdownEscaped(error.read(cx).source()).to_string());
                    markdown.push_str("\n\n");
                }
                markdown
            }
        }
    }

    pub fn user_message(&self) -> Option<&UserMessage> {
        if let AgentThreadEntry::UserMessage(message) = self {
            Some(message)
        } else {
            None
        }
    }

    pub fn diffs(&self) -> impl Iterator<Item = &Entity<Diff>> {
        if let AgentThreadEntry::ToolCall(call) = self {
            itertools::Either::Left(call.diffs())
        } else {
            itertools::Either::Right(std::iter::empty())
        }
    }

    pub fn terminals(&self) -> impl Iterator<Item = &Entity<Terminal>> {
        if let AgentThreadEntry::ToolCall(call) = self {
            itertools::Either::Left(call.terminals())
        } else {
            itertools::Either::Right(std::iter::empty())
        }
    }

    pub fn location(&self, ix: usize) -> Option<(ToolCallLocation, Option<AgentLocation>)> {
        if let AgentThreadEntry::ToolCall(ToolCall {
            locations,
            resolved_locations,
            ..
        }) = self
        {
            Some((
                locations.get(ix)?.clone(),
                resolved_locations.get(ix).cloned().flatten(),
            ))
        } else {
            None
        }
    }
}

impl AcpThread {
    pub(super) fn claim_images(&mut self, ix: usize, cx: &mut App) {
        let Some(entry) = self.entries.get(ix) else {
            return;
        };
        for image in entry.images() {
            self.image_claims.entry(image.id()).or_insert_with(|| {
                image.claim_asset(cx);
                image.clone()
            });
        }
    }

    pub(super) fn push_entry(&mut self, entry: AgentThreadEntry, cx: &mut Context<Self>) {
        self.flush_streaming_text(cx);
        self.entries.push(entry);
        cx.emit(AcpThreadEvent::NewEntry);
    }

    pub(super) fn truncate_entries(&mut self, index: usize, cx: &mut Context<Self>) {
        let removed = index..self.entries.len();
        let removed_requests = self
            .entries
            .iter()
            .skip(index)
            .filter_map(|entry| match entry {
                AgentThreadEntry::ToolCall(call) => call.authorization_id(),
                _ => None,
            })
            .collect::<Vec<_>>();
        self.entries.truncate(index);
        self.cursors.truncate(&self.entries);
        self.claimed_entry_count = self.claimed_entry_count.min(index);
        let images = self
            .entries
            .iter()
            .flat_map(AgentThreadEntry::images)
            .map(|image| image.id())
            .collect::<HashSet<_>>();
        for (_, image) in self.image_claims.extract_if(|id, _| !images.contains(id)) {
            image.release_asset(cx);
        }
        for id in removed_requests {
            self.resolve_permission_request(id, RequestPermissionOutcome::Cancelled, cx);
        }
        // Unanchored prompts cannot remain valid across a transcript rollback.
        self.cancel_generic_permission_requests(cx);
        if !removed.is_empty() {
            cx.emit(AcpThreadEvent::EntriesRemoved(removed));
        }
    }
}
