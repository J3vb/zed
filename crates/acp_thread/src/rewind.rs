use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, ClientUserMessageId, ElicitationChange,
    RewindTarget, UserMessage,
};
use action_log::ActionLogTelemetry;
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Result, anyhow};
use collections::HashSet;
use gpui::{Context, Task};

impl AcpThread {
    pub fn rewind_to_cursor(
        &mut self,
        index: usize,
        cursor_id: acp_v2::CursorId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.edit_target(index, cx) != Some(RewindTarget::Cursor(cursor_id.clone())) {
            return Task::ready(Err(anyhow!("This message can no longer be edited")));
        }

        self.last_rewind = None;
        let response = self
            .connection
            .rewind_session(self.session_id(), cursor_id.clone(), cx);
        cx.spawn(async move |this, cx| {
            let result = response.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    if error
                        .downcast_ref::<agent_client_protocol::Error>()
                        .is_some_and(|error| {
                            error.code == agent_client_protocol::ErrorCode::INVALID_PARAMS
                        })
                    {
                        this.apply_cursor_update(
                            acp_v2::CursorUpdate::new(cursor_id).capabilities(MaybeUndefined::Null),
                            cx,
                        );
                    }
                    return Err(error);
                }
                // Only the update changes history. A response alone isn't enough to
                // safely send a replacement prompt.
                anyhow::ensure!(
                    this.last_rewind.as_ref() == Some(&cursor_id),
                    "The agent did not confirm the requested rewind"
                );
                Ok(())
            })?
        })
    }

    pub fn apply_session_rewound(
        &mut self,
        cursor_id: acp_v2::CursorId,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some((mut index, chunk_index)) = self.cursors.take_rewind(&cursor_id, &self.entries)
        else {
            self.push_notice(
                acp_v2::Notice::new(
                    acp_v2::NoticeSeverity::Warning,
                    "The agent rewound to an unknown position",
                )
                .description("This conversation may still show messages the agent removed."),
                cx,
            );
            anyhow::bail!("Cannot rewind to unknown cursor {cursor_id}");
        };
        self.flush_streaming_text(cx);
        if chunk_index > 0
            && let Some(AgentThreadEntry::AssistantMessage(message)) = self.entries.get_mut(index)
        {
            message.chunks.truncate(chunk_index);
            cx.emit(AcpThreadEvent::EntryUpdated(index));
            index += 1;
        }
        self.rewind_entries(index, cx);
        self.last_rewind = Some(cursor_id);
        Ok(())
    }

    fn rewind_entries(&mut self, index: usize, cx: &mut Context<Self>) {
        let retained_terminals = self
            .entries
            .iter()
            .take(index)
            .flat_map(AgentThreadEntry::terminals)
            .map(|terminal| terminal.entity_id())
            .collect::<HashSet<_>>();
        for entry in self.entries.iter().skip(index) {
            if let AgentThreadEntry::Elicitation(id) = entry {
                if let Some(ElicitationChange::Responded) =
                    self.elicitations.cancel_elicitation_by_id(id)
                {
                    cx.emit(AcpThreadEvent::ElicitationResponded(id.clone()));
                }
                self.elicitations
                    .elicitations
                    .retain(|elicitation| elicitation.id != *id);
            }
            for terminal in entry.terminals() {
                if retained_terminals.contains(&terminal.entity_id()) {
                    continue;
                }
                let id = terminal.read(cx).id();
                if let Some(terminal) = self.terminals.remove(id) {
                    terminal.update(cx, |terminal, cx| terminal.kill(cx));
                }
            }
        }
        self.truncate_entries(index, cx);
    }

    /// Native rewinds also reject pending edits to the workspace.
    pub fn rewind(
        &mut self,
        client_id: ClientUserMessageId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let Some(truncate) = self.connection.truncate(self.session_id(), cx) else {
            return Task::ready(Err(anyhow!("not supported")));
        };

        self.flush_streaming_text(cx);
        let telemetry = ActionLogTelemetry::from(&*self);
        cx.spawn(async move |this, cx| {
            cx.update(|cx| truncate.run(client_id.clone(), cx)).await?;
            this.update(cx, |this, cx| {
                this.flush_streaming_text(cx);
                if let Some((ix, _)) = this.user_message_mut(&client_id) {
                    this.rewind_entries(ix, cx);
                }
                this.action_log().update(cx, |action_log, cx| {
                    action_log.reject_all_edits(Some(telemetry), cx)
                })
            })?
            .await;
            Ok(())
        })
    }

    pub(super) fn last_user_message(&mut self) -> Option<(usize, &mut UserMessage)> {
        self.entries
            .iter_mut()
            .enumerate()
            .rev()
            .find_map(|(ix, entry)| {
                if let AgentThreadEntry::UserMessage(message) = entry {
                    Some((ix, message))
                } else {
                    None
                }
            })
    }

    fn user_message_mut(
        &mut self,
        client_id: &ClientUserMessageId,
    ) -> Option<(usize, &mut UserMessage)> {
        self.entries.iter_mut().enumerate().find_map(|(ix, entry)| {
            if let AgentThreadEntry::UserMessage(message) = entry {
                if message.client_id.as_ref() == Some(client_id) {
                    Some((ix, message))
                } else {
                    None
                }
            } else {
                None
            }
        })
    }
}
