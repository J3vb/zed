use super::{
    AcpThread, AgentThreadEntry, MessageIdentity, MessageKind, MessageLocation, MetadataUpdate,
    SessionMessage, SessionMessageSide, StreamingTextTarget,
};
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result};
use gpui::Context;

impl AcpThread {
    pub fn upsert_user_message(
        &mut self,
        update: acp_v2::UserMessage,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.update_keyed_message(
            MessageKind::User,
            update.message_id,
            update.content,
            MetadataUpdate::V2(update.meta),
            cx,
        )
    }

    pub fn upsert_assistant_message(
        &mut self,
        update: acp_v2::AgentMessage,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.update_keyed_message(
            MessageKind::Assistant,
            update.message_id,
            update.content,
            MetadataUpdate::V2(update.meta),
            cx,
        )
    }

    pub fn upsert_thought(
        &mut self,
        update: acp_v2::AgentThought,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.update_keyed_message(
            MessageKind::Thought,
            update.message_id,
            update.content,
            MetadataUpdate::V2(update.meta),
            cx,
        )
    }

    pub fn upsert_session_message(
        &mut self,
        update: acp_v2::SessionMessage,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.upsert_session_message_inner(update, MetadataUpdate::V2, cx)
    }

    pub(super) fn upsert_session_message_inner(
        &mut self,
        update: acp_v2::SessionMessage,
        metadata: fn(MaybeUndefined<acp_v2::Meta>) -> MetadataUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let previous_entry_count = self.entries.len();
        let location = self.keyed_message_location(MessageKind::Session, update.message_id, cx)?;
        let Some(AgentThreadEntry::SessionMessage(message)) =
            self.entries.get_mut(location.entry_index())
        else {
            anyhow::bail!("session message disappeared during update");
        };
        // Omitted keeps the stored value, `null` clears it, and a value replaces it.
        update
            .sender_session_id
            .update_to(&mut message.sender_session_id);
        update
            .recipient_session_id
            .update_to(&mut message.recipient_session_id);
        update
            .sender_message_id
            .update_to(&mut message.sender_message_id);
        update
            .recipient_message_id
            .update_to(&mut message.recipient_message_id);
        self.replace_message_content(
            location,
            MessageKind::Session,
            update.content,
            metadata(update.meta),
            previous_entry_count,
            cx,
        )
    }

    /// The index of this transcript's view of `message`, a session message whose other view
    /// is in the transcript of `message_session_id`. The views are linked by `message`'s
    /// reference to the view here or, when it has none, by a view here that refers back to
    /// it. Views whose references name other messages are unlinked, and a referenced view
    /// that has not arrived yet is not found.
    pub fn linked_session_message(
        &self,
        message: &SessionMessage,
        message_session_id: &acp_v2::SessionId,
    ) -> Option<usize> {
        let MessageIdentity::Keyed(message_id) = &message.identity else {
            return None;
        };
        let own_session_id = self.session_id();
        let (reference, other_participant, message_is_outgoing) =
            match message.side(message_session_id) {
                SessionMessageSide::Outgoing { recipient } => {
                    (message.recipient_message_id.as_ref(), recipient, true)
                }
                SessionMessageSide::Incoming { sender } => {
                    (message.sender_message_id.as_ref(), sender, false)
                }
                SessionMessageSide::Unknown => return None,
            };
        if other_participant.is_some_and(|participant| participant != own_session_id) {
            return None;
        }
        /// A view of the same message here is on the other side. Returns that view's
        /// participant in `message_session_id`'s place, when known, and its reference back.
        fn other_view<'a>(
            view: &'a SessionMessage,
            own_session_id: &acp_v2::SessionId,
            message_is_outgoing: bool,
        ) -> Option<(Option<&'a acp_v2::SessionId>, Option<&'a acp_v2::MessageId>)> {
            match view.side(own_session_id) {
                SessionMessageSide::Incoming { sender } if message_is_outgoing => {
                    Some((sender, view.sender_message_id.as_ref()))
                }
                SessionMessageSide::Outgoing { recipient } if !message_is_outgoing => {
                    Some((recipient, view.recipient_message_id.as_ref()))
                }
                SessionMessageSide::Unknown if message_is_outgoing => {
                    Some((None, view.sender_message_id.as_ref()))
                }
                SessionMessageSide::Unknown => Some((None, view.recipient_message_id.as_ref())),
                _ => None,
            }
        }
        let mut session_messages =
            self.entries
                .iter()
                .enumerate()
                .filter_map(|(entry_ix, entry)| match entry {
                    AgentThreadEntry::SessionMessage(view) => Some((entry_ix, view)),
                    _ => None,
                });
        if let Some(reference) = reference {
            let (entry_ix, view) = session_messages.find(
                |(_, view)| matches!(&view.identity, MessageIdentity::Keyed(id) if id == reference),
            )?;
            let (participant, back_reference) =
                other_view(view, own_session_id, message_is_outgoing)?;
            (participant.is_none_or(|participant| participant == message_session_id)
                && back_reference.is_none_or(|back_reference| back_reference == message_id))
            .then_some(entry_ix)
        } else {
            // The view's reference is a message ID in `message_session_id`'s transcript, so
            // it only identifies `message` when that participant is known.
            session_messages.find_map(|(entry_ix, view)| {
                let (participant, back_reference) =
                    other_view(view, own_session_id, message_is_outgoing)?;
                (participant == Some(message_session_id) && back_reference == Some(message_id))
                    .then_some(entry_ix)
            })
        }
    }

    pub fn append_session_message_chunk(
        &mut self,
        chunk: acp_v2::SessionMessageChunk,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        // A chunk carries only content: its metadata does not patch the message's.
        let previous_entry_count = self.entries.len();
        let location = self.keyed_message_location(MessageKind::Session, chunk.message_id, cx)?;
        self.append_message_content(
            location,
            MessageKind::Session,
            chunk.content,
            previous_entry_count,
            cx,
        )
    }

    fn update_keyed_message(
        &mut self,
        kind: MessageKind,
        id: acp_v2::MessageId,
        content: MaybeUndefined<Vec<acp_v2::ContentBlock>>,
        meta: MetadataUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let previous_entry_count = self.entries.len();
        let location = self.keyed_message_location(kind, id, cx)?;
        self.replace_message_content(location, kind, content, meta, previous_entry_count, cx)
    }

    fn replace_message_content(
        &mut self,
        location: MessageLocation,
        kind: MessageKind,
        content: MaybeUndefined<Vec<acp_v2::ContentBlock>>,
        meta: MetadataUpdate,
        previous_entry_count: usize,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if !content.is_undefined()
            && self
                .streaming_text_buffer
                .as_ref()
                .is_some_and(|buffer| location.is_streaming_target(&buffer.target))
        {
            // Pending text belongs to the superseded snapshot, even when the
            // replacement reuses its Markdown entity.
            self.streaming_text_buffer.take();
        }

        let language_registry = self.project.read(cx).languages().clone();
        let path_style = self.project.read(cx).path_style(cx);
        let (message_content, message_meta) = location
            .fields_mut(&mut self.entries)
            .context("message disappeared during update")?;
        let replacement = match content {
            MaybeUndefined::Undefined => None,
            MaybeUndefined::Null => Some(Vec::new()),
            MaybeUndefined::Value(content) => Some(content),
        };
        if let Some(replacement) = replacement {
            if kind == MessageKind::User {
                message_content.replace_prompt(replacement, &language_registry, path_style, cx);
            } else {
                message_content.replace(replacement, &language_registry, path_style, cx);
            }
        }
        meta.apply(message_meta);
        self.emit_message_update(location, previous_entry_count, cx);
        Ok(())
    }

    pub fn append_message_chunk(
        &mut self,
        kind: MessageKind,
        chunk: acp_v2::ContentChunk,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        // Chunk-envelope metadata does not patch the message's metadata.
        let acp_v2::ContentChunk {
            message_id,
            content,
            ..
        } = chunk;
        let previous_entry_count = self.entries.len();
        let location = self.keyed_message_location(kind, message_id, cx)?;
        self.append_message_content(location, kind, content, previous_entry_count, cx)
    }

    fn append_message_content(
        &mut self,
        location: MessageLocation,
        kind: MessageKind,
        content: acp_v2::ContentBlock,
        previous_entry_count: usize,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let content = match content {
            acp_v2::ContentBlock::Text(text) => {
                let (content, _) = location
                    .fields_mut(&mut self.entries)
                    .context("message disappeared during append")?;
                if let MessageLocation::Assistant {
                    entry_index,
                    chunk_index,
                } = location
                    && let Some(markdown) = content.trailing_text().cloned()
                {
                    let text_len = text.text.len();
                    let source_index = content.append_deferred_text(text);
                    self.buffer_streaming_text(
                        StreamingTextTarget {
                            entry_index,
                            chunk_index,
                            markdown,
                        },
                        source_index,
                        text_len,
                        cx,
                    );
                    self.emit_message_update(location, previous_entry_count, cx);
                    return Ok(());
                }
                acp_v2::ContentBlock::Text(text)
            }
            content => content,
        };

        if self
            .streaming_text_buffer
            .as_ref()
            .is_some_and(|buffer| location.is_streaming_target(&buffer.target))
        {
            self.flush_streaming_text(cx);
        }
        let language_registry = self.project.read(cx).languages().clone();
        let path_style = self.project.read(cx).path_style(cx);
        let (message_content, _) = location
            .fields_mut(&mut self.entries)
            .context("message disappeared during append")?;
        if kind == MessageKind::User {
            message_content.append_prompt(content, &language_registry, path_style, cx);
        } else {
            message_content.append(content, &language_registry, path_style, cx);
        }
        self.emit_message_update(location, previous_entry_count, cx);
        Ok(())
    }
}
