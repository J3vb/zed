use super::{
    AcpThread, AgentThreadEntry, AssistantMessage, AssistantMessageChunk, MessageContent,
    MessageIdentity, can_merge_message_chunks,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{ActivityGuard, Context, Entity, Task};
use markdown::Markdown;
use std::time::Duration;
use ui::App;

pub(super) enum IdleSleepPrevention {
    Inactive,
    Acquiring { _task: Task<()> },
    Active { _guard: ActivityGuard },
    Failed,
}

#[derive(Default)]
pub(super) struct TextCursor {
    pub(super) source_index: usize,
    pub(super) byte_offset: usize,
    pub(super) pending_bytes: usize,
}

impl TextCursor {
    pub(super) fn take(
        &mut self,
        sources: &[acp_v2::ContentBlock],
        max_bytes: usize,
    ) -> Option<String> {
        let max_bytes = max_bytes.min(self.pending_bytes);
        let mut revealed = String::with_capacity(max_bytes);
        while revealed.len() < max_bytes {
            let acp_v2::ContentBlock::Text(text) = sources.get(self.source_index)? else {
                return None;
            };
            let pending = text.text.get(self.byte_offset..)?;
            let boundary = pending.ceil_char_boundary(max_bytes - revealed.len());
            self.pending_bytes = self.pending_bytes.checked_sub(boundary)?;
            revealed.push_str(&pending[..boundary]);
            self.byte_offset += boundary;
            if self.byte_offset == text.text.len() {
                self.source_index += 1;
                self.byte_offset = 0;
            }
        }
        Some(revealed)
    }
}

#[derive(PartialEq)]
pub(super) struct StreamingTextTarget {
    pub(super) entry_index: usize,
    pub(super) chunk_index: usize,
    pub(super) markdown: Entity<Markdown>,
}

impl StreamingTextTarget {
    fn content<'a>(&self, entries: &'a [AgentThreadEntry]) -> Option<&'a MessageContent> {
        let AgentThreadEntry::AssistantMessage(message) = entries.get(self.entry_index)? else {
            return None;
        };
        let (AssistantMessageChunk::Message { block, .. }
        | AssistantMessageChunk::Thought { block, .. }) = message.chunks.get(self.chunk_index)?;
        // A removed entry's position can be reused before the next reveal tick.
        (block.trailing_text()? == &self.markdown).then_some(block)
    }
}

pub(super) struct StreamingTextBuffer {
    pub(super) cursor: TextCursor,
    /// The number of bytes to reveal per timer turn.
    bytes_to_reveal_per_tick: usize,
    pub(super) target: StreamingTextTarget,
    _reveal_task: Task<()>,
}

impl StreamingTextBuffer {
    /// The number of milliseconds between each timer tick, controlling how quickly
    /// text is revealed.
    const TASK_UPDATE_MS: u64 = 16;
    /// The time in milliseconds to reveal the entire pending text.
    const REVEAL_TARGET: f32 = 200.0;

    fn reveal(&mut self, entries: &[AgentThreadEntry], max_bytes: usize, cx: &mut App) -> bool {
        let Some(content) = self.target.content(entries) else {
            return false;
        };
        let Some(revealed) = self.cursor.take(content.source_blocks(), max_bytes) else {
            log::error!("Invalid source cursor for streaming agent text");
            return false;
        };
        if !revealed.is_empty() {
            self.target
                .markdown
                .update(cx, |markdown, cx| markdown.append(&revealed, cx));
        }
        true
    }
}

impl AcpThread {
    pub(super) fn streaming_content_target(
        &mut self,
        message_id: Option<&acp_v1::MessageId>,
        is_thought: bool,
        indented: bool,
    ) -> Option<(&mut MessageContent, StreamingTextTarget)> {
        let (entry_index, last_entry) = self.entries.iter_mut().enumerate().next_back()?;
        if let AgentThreadEntry::AssistantMessage(AssistantMessage {
            chunks,
            indented: existing_indented,
            ..
        }) = last_entry
            && *existing_indented == indented
            && let Some((chunk_index, chunk)) = chunks.iter_mut().enumerate().next_back()
        {
            match (chunk, is_thought) {
                (
                    AssistantMessageChunk::Message {
                        identity: MessageIdentity::Legacy(existing_id),
                        block,
                        ..
                    },
                    false,
                )
                | (
                    AssistantMessageChunk::Thought {
                        identity: MessageIdentity::Legacy(existing_id),
                        block,
                        ..
                    },
                    true,
                ) if can_merge_message_chunks(existing_id.as_ref(), message_id) => {
                    let markdown = block.trailing_text()?.clone();
                    if existing_id.is_none() {
                        *existing_id = message_id.cloned();
                    }
                    Some((
                        block,
                        StreamingTextTarget {
                            entry_index,
                            chunk_index,
                            markdown,
                        },
                    ))
                }
                _ => None,
            }
        } else {
            None
        }
    }

    /// Add text to the streaming buffer. If the target changed (e.g. switching
    /// from thoughts to message text), flush the old buffer first.
    pub(super) fn buffer_streaming_text(
        &mut self,
        target: StreamingTextTarget,
        source_index: usize,
        text_len: usize,
        cx: &mut Context<Self>,
    ) {
        if let Some(buffer) = &mut self.streaming_text_buffer
            && buffer.target == target
        {
            buffer.cursor.pending_bytes += text_len;
            buffer.bytes_to_reveal_per_tick = (buffer.cursor.pending_bytes as f32
                / StreamingTextBuffer::REVEAL_TARGET
                * StreamingTextBuffer::TASK_UPDATE_MS as f32)
                .ceil() as usize;
            return;
        }
        self.flush_streaming_text(cx);

        let _reveal_task = self.start_streaming_reveal(cx);
        let bytes_to_reveal = (text_len as f32 / StreamingTextBuffer::REVEAL_TARGET
            * StreamingTextBuffer::TASK_UPDATE_MS as f32)
            .ceil() as usize;
        self.streaming_text_buffer = Some(StreamingTextBuffer {
            cursor: TextCursor {
                source_index,
                byte_offset: 0,
                pending_bytes: text_len,
            },
            bytes_to_reveal_per_tick: bytes_to_reveal,
            target,
            _reveal_task,
        });
    }

    /// Flush all buffered streaming text into the Markdown entity immediately.
    pub(super) fn flush_streaming_text(&mut self, cx: &mut Context<Self>) {
        if let Some(mut buffer) = self.streaming_text_buffer.take() {
            buffer.reveal(&self.entries, usize::MAX, cx);
        }
    }

    pub(super) fn shrink_message_source_capacity(&mut self, first_entry_index: usize) {
        for entry in self.entries.iter_mut().skip(first_entry_index) {
            match entry {
                AgentThreadEntry::UserMessage(message) => message.content.shrink_source_capacity(),
                AgentThreadEntry::AssistantMessage(message) => {
                    for chunk in &mut message.chunks {
                        let (AssistantMessageChunk::Message { block, .. }
                        | AssistantMessageChunk::Thought { block, .. }) = chunk;
                        block.shrink_source_capacity();
                    }
                }
                _ => {}
            }
        }
    }

    /// Reveals retained source text gradually without changing its content.
    fn start_streaming_reveal(&self, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(StreamingTextBuffer::TASK_UPDATE_MS))
                    .await;

                let should_continue = this
                    .update(cx, |this, cx| {
                        let Some(buffer) = &mut this.streaming_text_buffer else {
                            return false;
                        };

                        let valid =
                            buffer.reveal(&this.entries, buffer.bytes_to_reveal_per_tick, cx);
                        if !valid {
                            this.streaming_text_buffer.take();
                        }
                        valid
                    })
                    .unwrap_or(false);

                if !should_continue {
                    break;
                }
            }
        })
    }
}
