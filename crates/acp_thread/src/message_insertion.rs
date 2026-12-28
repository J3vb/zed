use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, AssistantMessage, AssistantMessageChunk,
    ClientUserMessageId, MessageContent, MessageIdentity, MessageKind, MessageLocation,
    SessionMessage, UserMessage, can_merge_message_chunks,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::Context;

impl AcpThread {
    pub(super) fn keyed_message_location(
        &mut self,
        kind: MessageKind,
        id: acp_v2::MessageId,
        cx: &mut Context<Self>,
    ) -> Result<MessageLocation> {
        // Scan the authoritative records so rewind and refusal need no secondary
        // index maintenance. Most chunks target the last record.
        let identity = MessageIdentity::Keyed(id);
        if let Some(location) = MessageLocation::find(&self.entries, kind, |key| *key == identity) {
            return Ok(location);
        }

        self.flush_streaming_text(cx);
        let entry_index = self.entries.len();
        match kind {
            MessageKind::User => {
                self.entries
                    .push(AgentThreadEntry::UserMessage(UserMessage {
                        identity,
                        meta: None,
                        client_id: None,
                        is_optimistic: false,
                        content: MessageContent::default(),
                        indented: false,
                    }));
                Ok(MessageLocation::User { entry_index })
            }
            MessageKind::Session => {
                self.entries
                    .push(AgentThreadEntry::SessionMessage(SessionMessage {
                        identity,
                        sender_session_id: None,
                        recipient_session_id: None,
                        sender_message_id: None,
                        recipient_message_id: None,
                        meta: None,
                        content: MessageContent::default(),
                    }));
                Ok(MessageLocation::Session { entry_index })
            }
            MessageKind::Assistant | MessageKind::Thought => {
                let chunk = if kind == MessageKind::Thought {
                    AssistantMessageChunk::Thought {
                        identity,
                        meta: None,
                        block: MessageContent::default(),
                    }
                } else {
                    AssistantMessageChunk::Message {
                        identity,
                        meta: None,
                        block: MessageContent::default(),
                    }
                };
                if let Some(AgentThreadEntry::AssistantMessage(message)) = self.entries.last_mut()
                    && !message.indented
                    && !message.is_subagent_output
                {
                    let chunk_index = message.chunks.len();
                    message.chunks.push(chunk);
                    Ok(MessageLocation::Assistant {
                        entry_index: entry_index - 1,
                        chunk_index,
                    })
                } else {
                    self.entries
                        .push(AgentThreadEntry::AssistantMessage(AssistantMessage {
                            chunks: vec![chunk],
                            indented: false,
                            is_subagent_output: false,
                        }));
                    Ok(MessageLocation::Assistant {
                        entry_index,
                        chunk_index: 0,
                    })
                }
            }
        }
    }

    pub(super) fn emit_message_update(
        &mut self,
        location: MessageLocation,
        previous_entry_count: usize,
        cx: &mut Context<Self>,
    ) {
        if self.submissions.receipt_transport().is_some()
            && let Some(AgentThreadEntry::UserMessage(message)) =
                self.entries.get(location.entry_index())
            && let MessageIdentity::Keyed(id) = &message.identity
        {
            let id = id.clone();
            self.observe_submission_echo(&id, cx);
        }
        if self.entries.len() > previous_entry_count {
            cx.emit(AcpThreadEvent::NewEntry);
        } else {
            cx.emit(AcpThreadEvent::EntryUpdated(location.entry_index()));
        }
    }

    pub fn push_user_content_block(
        &mut self,
        client_id: Option<ClientUserMessageId>,
        chunk: acp_v2::ContentBlock,
        cx: &mut Context<Self>,
    ) {
        self.push_user_content_block_with_indent(client_id, chunk, false, cx)
    }

    pub fn push_user_content_block_with_indent(
        &mut self,
        client_id: Option<ClientUserMessageId>,
        chunk: acp_v2::ContentBlock,
        indented: bool,
        cx: &mut Context<Self>,
    ) {
        self.push_user_content_block_with_protocol_id(
            client_id.clone(),
            client_id.is_some(),
            None,
            chunk,
            indented,
            cx,
        )
    }

    pub(super) fn push_user_content_block_from_agent(
        &mut self,
        id: Option<acp_v1::MessageId>,
        chunk: acp_v2::ContentBlock,
        cx: &mut Context<Self>,
    ) {
        self.push_user_content_block_with_protocol_id(None, false, id, chunk, false, cx)
    }

    pub(super) fn push_user_content_block_with_protocol_id(
        &mut self,
        incoming_client_id: Option<ClientUserMessageId>,
        is_optimistic: bool,
        protocol_id: Option<acp_v1::MessageId>,
        chunk: acp_v2::ContentBlock,
        indented: bool,
        cx: &mut Context<Self>,
    ) {
        let language_registry = self.project.read(cx).languages().clone();
        let path_style = self.project.read(cx).path_style(cx);
        let entries_len = self.entries.len();
        self.flush_streaming_text(cx);

        if let Some(last_entry) = self.entries.last_mut()
            && let AgentThreadEntry::UserMessage(UserMessage {
                identity: MessageIdentity::Legacy(existing_protocol_id),
                client_id: existing_client_id,
                content,
                is_optimistic: existing_is_optimistic,
                indented: existing_indented,
                ..
            }) = last_entry
            && *existing_indented == indented
            && can_merge_message_chunks(existing_protocol_id.as_ref(), protocol_id.as_ref())
            && !(*existing_is_optimistic
                && !is_optimistic
                && existing_protocol_id.is_none()
                && protocol_id.is_some())
        {
            if let Some(incoming_client_id) = incoming_client_id {
                *existing_client_id = Some(incoming_client_id);
            }
            *existing_is_optimistic |= is_optimistic;
            if existing_protocol_id.is_none() {
                *existing_protocol_id = protocol_id;
            }
            content.append_prompt(chunk, &language_registry, path_style, cx);
            let idx = entries_len - 1;
            cx.emit(AcpThreadEvent::EntryUpdated(idx));
        } else {
            let mut content = MessageContent::default();
            content.append_prompt(chunk, &language_registry, path_style, cx);
            self.push_entry(
                AgentThreadEntry::UserMessage(UserMessage {
                    identity: MessageIdentity::Legacy(protocol_id),
                    meta: None,
                    client_id: incoming_client_id,
                    is_optimistic,
                    content,
                    indented,
                }),
                cx,
            );
        }
    }

    pub fn push_assistant_content_block(
        &mut self,
        chunk: acp_v2::ContentBlock,
        is_thought: bool,
        cx: &mut Context<Self>,
    ) {
        self.push_assistant_content_block_with_indent(chunk, is_thought, false, cx)
    }

    pub fn push_assistant_content_block_with_indent(
        &mut self,
        chunk: acp_v2::ContentBlock,
        is_thought: bool,
        indented: bool,
        cx: &mut Context<Self>,
    ) {
        self.push_assistant_content_block_with_message_id(None, chunk, is_thought, indented, cx)
    }

    pub(super) fn push_assistant_content_block_with_message_id(
        &mut self,
        message_id: Option<acp_v1::MessageId>,
        chunk: acp_v2::ContentBlock,
        is_thought: bool,
        indented: bool,
        cx: &mut Context<Self>,
    ) {
        let path_style = self.project.read(cx).path_style(cx);

        // For text chunks going to an existing Markdown block, buffer for smooth
        // streaming instead of appending all at once which may feel more choppy.
        let chunk = match chunk {
            acp_v2::ContentBlock::Text(text) => {
                if let Some((content, target)) =
                    self.streaming_content_target(message_id.as_ref(), is_thought, indented)
                {
                    let text_len = text.text.len();
                    let source_index = content.append_deferred_text(text);
                    cx.emit(AcpThreadEvent::EntryUpdated(target.entry_index));
                    self.buffer_streaming_text(target, source_index, text_len, cx);
                    return;
                }
                acp_v2::ContentBlock::Text(text)
            }
            chunk => chunk,
        };

        let language_registry = self.project.read(cx).languages().clone();
        let entries_len = self.entries.len();
        self.flush_streaming_text(cx);
        if let Some(last_entry) = self.entries.last_mut()
            && let AgentThreadEntry::AssistantMessage(AssistantMessage {
                chunks,
                indented: existing_indented,
                is_subagent_output: _,
            }) = last_entry
            && *existing_indented == indented
        {
            let idx = entries_len - 1;
            cx.emit(AcpThreadEvent::EntryUpdated(idx));
            match (chunks.last_mut(), is_thought) {
                (
                    Some(AssistantMessageChunk::Message {
                        identity: MessageIdentity::Legacy(existing_id),
                        block,
                        ..
                    }),
                    false,
                )
                | (
                    Some(AssistantMessageChunk::Thought {
                        identity: MessageIdentity::Legacy(existing_id),
                        block,
                        ..
                    }),
                    true,
                ) if can_merge_message_chunks(existing_id.as_ref(), message_id.as_ref()) => {
                    if existing_id.is_none() {
                        *existing_id = message_id;
                    }
                    block.append(chunk, &language_registry, path_style, cx)
                }
                _ => {
                    let block = MessageContent::new(chunk, &language_registry, path_style, cx);
                    if is_thought {
                        chunks.push(AssistantMessageChunk::Thought {
                            identity: MessageIdentity::Legacy(message_id),
                            meta: None,
                            block,
                        })
                    } else {
                        chunks.push(AssistantMessageChunk::Message {
                            identity: MessageIdentity::Legacy(message_id),
                            meta: None,
                            block,
                        })
                    }
                }
            }
        } else {
            let block = MessageContent::new(chunk, &language_registry, path_style, cx);
            let chunk = if is_thought {
                AssistantMessageChunk::Thought {
                    identity: MessageIdentity::Legacy(message_id),
                    meta: None,
                    block,
                }
            } else {
                AssistantMessageChunk::Message {
                    identity: MessageIdentity::Legacy(message_id),
                    meta: None,
                    block,
                }
            };

            self.push_entry(
                AgentThreadEntry::AssistantMessage(AssistantMessage {
                    chunks: vec![chunk],
                    indented,
                    is_subagent_output: false,
                }),
                cx,
            );
        }
    }
}
