use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, MessageIdentity, MetadataUpdate,
    can_merge_message_chunks, commands, compaction, config_options, content, notices,
    plan_id_from_v1,
};
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use feature_flags::{AcpBetaFeatureFlag, FeatureFlagAppExt as _};
use gpui::Context;
use std::mem;

impl AcpThread {
    pub fn handle_session_update(
        &mut self,
        update: acp_v1::SessionUpdate,
        cx: &mut Context<Self>,
    ) -> Result<(), acp_v1::Error> {
        match update {
            acp_v1::SessionUpdate::UserMessageChunk(acp_v1::ContentChunk {
                content,
                message_id,
                ..
            }) => {
                let content = content::from_v1(content).map_err(acp_v1::Error::from)?;
                // We optimistically add the full user prompt before calling `prompt`.
                // Some ACP servers echo user chunks back over updates. Skip echoed
                // chunks only when they match the local optimistic message.
                let already_in_user_message = self
                    .entries
                    .last_mut()
                    .and_then(|entry| match entry {
                        AgentThreadEntry::UserMessage(message) => Some(message),
                        _ => None,
                    })
                    .is_some_and(|message| {
                        let MessageIdentity::Legacy(protocol_id) = &mut message.identity else {
                            return false;
                        };
                        let already_in_user_message = message.is_optimistic
                            && message.content.source_blocks().contains(&content)
                            && can_merge_message_chunks(protocol_id.as_ref(), message_id.as_ref());
                        if already_in_user_message && protocol_id.is_none() {
                            *protocol_id = message_id.clone();
                        }
                        already_in_user_message
                    });
                if !already_in_user_message {
                    self.push_user_content_block_from_agent(message_id, content, cx);
                }
            }
            acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk {
                content,
                message_id,
                ..
            }) => {
                self.push_assistant_content_block_with_message_id(
                    message_id,
                    content::from_v1(content).map_err(acp_v1::Error::from)?,
                    false,
                    false,
                    cx,
                );
            }
            acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk {
                content,
                message_id,
                ..
            }) => {
                self.push_assistant_content_block_with_message_id(
                    message_id,
                    content::from_v1(content).map_err(acp_v1::Error::from)?,
                    true,
                    false,
                    cx,
                );
            }
            acp_v1::SessionUpdate::ToolCall(tool_call) => {
                self.upsert_tool_call(tool_call, cx)?;
            }
            acp_v1::SessionUpdate::ToolCallUpdate(tool_call_update) => {
                self.update_tool_call(tool_call_update, cx)?;
            }
            acp_v1::SessionUpdate::CompactionUpdate(compaction_update) => {
                let mut update =
                    compaction::update_from_v1(compaction_update).map_err(acp_v1::Error::from)?;
                let metadata = MetadataUpdate::V1(mem::take(&mut update.meta));
                self.upsert_context_compaction_update_inner(update, metadata, cx);
            }
            acp_v1::SessionUpdate::CompactionSummaryChunk(summary_chunk) => {
                self.append_context_compaction_summary(
                    compaction::chunk_from_v1(summary_chunk).map_err(acp_v1::Error::from)?,
                    cx,
                );
            }
            acp_v1::SessionUpdate::Plan(plan) => {
                self.update_plan(plan, cx).map_err(acp_v1::Error::from)?;
            }
            acp_v1::SessionUpdate::PlanUpdate(update) => {
                self.apply_v1_plan_update(update, cx)
                    .map_err(acp_v1::Error::from)?;
            }
            acp_v1::SessionUpdate::PlanRemoved(removed) => {
                self.remove_plan(plan_id_from_v1(removed.plan_id), cx);
            }
            acp_v1::SessionUpdate::Notice(notice) => {
                self.push_notice(notices::from_v1(notice).map_err(acp_v1::Error::from)?, cx);
            }
            acp_v1::SessionUpdate::SessionInfoUpdate(info_update) => {
                self.update_session_info(info_update, cx);
            }
            acp_v1::SessionUpdate::AvailableCommandsUpdate(acp_v1::AvailableCommandsUpdate {
                available_commands,
                ..
            }) => {
                self.update_available_commands(
                    commands::from_v1(available_commands).map_err(acp_v1::Error::from)?,
                    cx,
                );
            }
            acp_v1::SessionUpdate::CurrentModeUpdate(acp_v1::CurrentModeUpdate {
                current_mode_id,
                ..
            }) => cx.emit(AcpThreadEvent::ModeUpdated(
                acp_v2::SessionConfigValueId::new(current_mode_id.0),
            )),
            acp_v1::SessionUpdate::ConfigOptionUpdate(acp_v1::ConfigOptionUpdate {
                config_options,
                ..
            }) => cx.emit(AcpThreadEvent::ConfigOptionsUpdated(
                config_options::from_v1(config_options).map_err(acp_v1::Error::from)?,
            )),
            acp_v1::SessionUpdate::UsageUpdate(update) => {
                // v1 metadata describes this report, not a patch to the previous one.
                self.usage_meta = update.meta;
                self.update_usage(
                    acp_v2::UsageUpdate::new()
                        .used(update.used)
                        .size(update.size)
                        // v1 has no way to clear the cost, so a missing cost leaves it unchanged.
                        .cost(update.cost.map_or(MaybeUndefined::Undefined, |cost| {
                            MaybeUndefined::Value(
                                acp_v2::Cost::new(cost.amount, cost.currency).meta(cost.meta),
                            )
                        }))
                        .cumulative_usage(if cx.has_flag::<AcpBetaFeatureFlag>() {
                            update.cumulative_usage.map_value(|cumulative| {
                                acp_v2::CumulativeUsage::new(acp_v2::Usage::new(
                                    cumulative.usage.total_tokens,
                                ))
                            })
                        } else {
                            MaybeUndefined::Undefined
                        }),
                    cx,
                );
            }
            acp_v1::SessionUpdate::TokenUsage(update) => {
                self.add_output_tokens(update.usage.output_tokens, cx);
            }
            acp_v1::SessionUpdate::SessionMessage(message) => {
                let content = match message.content {
                    MaybeUndefined::Undefined => MaybeUndefined::Undefined,
                    MaybeUndefined::Null => MaybeUndefined::Null,
                    MaybeUndefined::Value(blocks) => MaybeUndefined::Value(
                        blocks
                            .into_iter()
                            .map(content::from_v1)
                            .collect::<Result<Vec<_>>>()
                            .map_err(acp_v1::Error::from)?,
                    ),
                };
                self.upsert_session_message_inner(
                    acp_v2::SessionMessage::new(message.message_id.0)
                        .sender_session_id(
                            message
                                .sender_session_id
                                .map_value(|id| acp_v2::SessionId::new(id.0)),
                        )
                        .recipient_session_id(
                            message
                                .recipient_session_id
                                .map_value(|id| acp_v2::SessionId::new(id.0)),
                        )
                        .sender_message_id(
                            message
                                .sender_message_id
                                .map_value(|id| acp_v2::MessageId::new(id.0)),
                        )
                        .recipient_message_id(
                            message
                                .recipient_message_id
                                .map_value(|id| acp_v2::MessageId::new(id.0)),
                        )
                        .content(content)
                        .meta(message.meta),
                    MetadataUpdate::V1,
                    cx,
                )
                .map_err(acp_v1::Error::from)?;
            }
            acp_v1::SessionUpdate::SessionMessageChunk(chunk) => {
                self.append_session_message_chunk(
                    acp_v2::SessionMessageChunk::new(
                        chunk.message_id.0,
                        content::from_v1(chunk.content).map_err(acp_v1::Error::from)?,
                    ),
                    cx,
                )
                .map_err(acp_v1::Error::from)?;
            }
            acp_v1::SessionUpdate::CursorUpdate(update) => {
                // The session cursors RFD gives `cursor_update` the same wire shape in v1 and v2.
                self.cursors.apply(
                    serde_json::from_value(serde_json::to_value(update)?)?,
                    &self.entries,
                );
            }
            _ => {}
        }
        Ok(())
    }
}
