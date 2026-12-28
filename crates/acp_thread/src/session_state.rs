use super::{
    AcpThread, AcpThreadEvent, AgentSessionInfoUpdate, AgentThreadEntry, ForegroundActivity,
    RequestPermissionOutcome, SessionCost, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{Context, Entity, SharedString, Task};

impl AcpThread {
    pub(super) fn set_foreground_state(
        &mut self,
        state: acp_v2::StateUpdate,
        cx: &mut Context<Self>,
    ) {
        let previous_generation = self.activity.generation();
        self.activity
            .update(state, self.entries.len().saturating_sub(1));
        if self.activity.generation() != previous_generation {
            self.had_error = false;
            self.local_execution_error = None;
        }
        cx.notify();
    }

    pub fn sync_local_action_state(&mut self, cx: &mut Context<Self>) {
        if !self.foreground_activity().is_active() {
            return;
        }
        let desired = if self.has_pending_turn_action() {
            ForegroundActivity::RequiresAction
        } else {
            ForegroundActivity::Running
        };
        if desired != self.foreground_activity() {
            self.set_foreground_state(
                if desired == ForegroundActivity::RequiresAction {
                    acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new())
                } else {
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new())
                },
                cx,
            );
            cx.emit(AcpThreadEvent::StatusChanged);
        }
    }

    pub fn update_v2_subagent_state(
        &mut self,
        state: acp_v2::StateUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        // The agent can send the same state on the child's stream and on the
        // parent's. A second copy is not another outcome.
        if self.foreground_state() == Some(&state) {
            return Ok(());
        }
        self.update_session_state(state, cx)
    }

    pub fn update_session_state(
        &mut self,
        state: acp_v2::StateUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.uses_reported_activity(),
            "Session does not report foreground state"
        );
        let previous = self.foreground_activity();
        let was_in_progress = self.activity.in_progress();
        self.received_session_state = true;
        if self.subagent_association.is_some() && matches!(state, acp_v2::StateUpdate::Idle(_)) {
            let entry_count = self.entries.len();
            // Background updates can add entries between two snapshots of the same idle interval.
            match self.subagent_outcomes.last_mut() {
                Some((last_entry_count, last_state))
                    if previous == ForegroundActivity::Idle || *last_entry_count == entry_count =>
                {
                    *last_state = state.clone();
                }
                _ => self.subagent_outcomes.push((entry_count, state.clone())),
            }
        }
        self.set_foreground_state(state, cx);
        if let Some(acp_v2::StateUpdate::Idle(idle)) = self.activity.state() {
            let stop_reason = idle.stop_reason.clone();
            if was_in_progress {
                self.flush_streaming_text(cx);
                self.shrink_message_source_capacity(self.activity.first_entry_index());
                if self.parent_session_id.is_none() {
                    self.project
                        .update(cx, |project, cx| project.set_agent_location(None, cx));
                }
                self.had_error = matches!(
                    stop_reason,
                    Some(
                        acp_v2::StopReason::MaxTokens
                            | acp_v2::StopReason::Refusal
                            | acp_v2::StopReason::Error(_)
                    )
                );
                // Reported refusal does not authorize deleting agent-owned history.
                cx.emit(AcpThreadEvent::Stopped {
                    activity_generation: self.activity.generation(),
                    activity_duration: self.activity.duration(),
                    stop_reason: stop_reason.clone(),
                });
            }
            if self.subagent_association.is_some()
                && matches!(stop_reason, Some(acp_v2::StopReason::Cancelled))
            {
                if self.connection.answers_permission_requests_on_cancel() {
                    self.cancel_local_actions(RequestPermissionOutcome::Cancelled, cx);
                } else if was_in_progress {
                    // Only the agent knows which requests are still needed by background work.
                    self.mark_foreground_tool_calls_cancelled(cx);
                }
            }
        }
        if previous != self.foreground_activity() {
            cx.emit(AcpThreadEvent::StatusChanged);
        }
        if !was_in_progress
            && matches!(
                previous,
                ForegroundActivity::Unconfirmed | ForegroundActivity::Unknown
            )
            && self.foreground_activity() == ForegroundActivity::Idle
        {
            cx.emit(AcpThreadEvent::ActivityConfirmedIdle);
        }
        Ok(())
    }

    /// Forgets the reported foreground state without implying idle, as when an ACP
    /// subagent association clears its `state`. Work in progress stays in progress.
    pub fn clear_session_state(&mut self, cx: &mut Context<Self>) -> Result<()> {
        anyhow::ensure!(
            self.uses_reported_activity(),
            "Session does not report foreground state"
        );
        let previous = self.foreground_activity();
        self.activity.mark_unconfirmed();
        if previous != self.foreground_activity() {
            cx.emit(AcpThreadEvent::StatusChanged);
        }
        Ok(())
    }

    pub fn cost(&self) -> Option<&SessionCost> {
        self.cost.as_ref()
    }

    pub fn cumulative_tokens(&self) -> Option<u64> {
        self.cumulative_tokens
    }

    pub fn has_pending_edit_tool_calls(&self) -> bool {
        for entry in self.entries.iter().rev() {
            match entry {
                AgentThreadEntry::UserMessage(_) => return false,
                AgentThreadEntry::ToolCall(call)
                    if matches!(
                        call.status(),
                        ToolCallStatus::InProgress | ToolCallStatus::Pending
                    ) && call.diffs().next().is_some() =>
                {
                    return true;
                }
                AgentThreadEntry::ToolCall(_)
                | AgentThreadEntry::Elicitation(_)
                | AgentThreadEntry::AssistantMessage(_)
                | AgentThreadEntry::SessionMessage(_)
                | AgentThreadEntry::ContextCompaction(_) => {}
            }
        }

        false
    }

    pub fn has_in_progress_tool_calls(&self) -> bool {
        for entry in self.entries.iter().rev() {
            match entry {
                AgentThreadEntry::UserMessage(_) => return false,
                AgentThreadEntry::ToolCall(call)
                    if matches!(
                        call.status(),
                        ToolCallStatus::InProgress | ToolCallStatus::Pending
                    ) =>
                {
                    return true;
                }
                AgentThreadEntry::ToolCall(_)
                | AgentThreadEntry::Elicitation(_)
                | AgentThreadEntry::AssistantMessage(_)
                | AgentThreadEntry::SessionMessage(_)
                | AgentThreadEntry::ContextCompaction(_) => {}
            }
        }

        false
    }

    pub fn used_tools_since_last_user_message(&self) -> bool {
        for entry in self.entries.iter().rev() {
            match entry {
                AgentThreadEntry::UserMessage(..) => return false,
                AgentThreadEntry::AssistantMessage(..)
                | AgentThreadEntry::SessionMessage(_)
                | AgentThreadEntry::ContextCompaction(_)
                | AgentThreadEntry::Elicitation(_) => continue,
                AgentThreadEntry::ToolCall(..) => return true,
            }
        }

        false
    }

    pub fn update_session_info(
        &mut self,
        update: impl Into<AgentSessionInfoUpdate>,
        cx: &mut Context<Self>,
    ) {
        let update = update.into();
        let previous_title = self.session_info.title.clone();
        let had_provisional = update.has_title() && self.provisional_title.take().is_some();
        let changed = self.session_info.apply_update(update);
        if self.session_info.title != previous_title || had_provisional {
            cx.emit(AcpThreadEvent::TitleUpdated);
        }
        if changed || had_provisional {
            cx.notify();
        }
    }

    pub fn set_title(&mut self, title: SharedString, cx: &mut Context<Self>) -> Task<Result<()>> {
        let had_provisional = self.provisional_title.take().is_some();
        if self.session_info.title.as_ref() != Some(&title) {
            self.session_info.title = Some(title.clone());
            cx.emit(AcpThreadEvent::TitleUpdated);
            if let Some(request) = self
                .connection
                .set_title(self.session_id(), title.clone(), cx)
            {
                return cx.spawn(async move |thread, cx| {
                    let stored = request.await?;
                    if stored != title {
                        thread.update(cx, |thread, cx| {
                            if thread.session_info.title.as_ref() == Some(&title) {
                                thread.update_session_info(
                                    acp_v2::SessionInfoUpdate::new().title(stored.to_string()),
                                    cx,
                                );
                            }
                        })?;
                    }
                    Ok(())
                });
            }
        } else if had_provisional {
            cx.emit(AcpThreadEvent::TitleUpdated);
        }
        Task::ready(Ok(()))
    }

    /// Sets a provisional display title without propagating back to the
    /// underlying agent connection. This is used for quick preview titles
    /// (e.g. first 20 chars of the user message) that should be shown
    /// immediately but replaced once the LLM generates a proper title via
    /// `set_title`.
    pub fn set_provisional_title(&mut self, title: SharedString, cx: &mut Context<Self>) {
        self.provisional_title = Some(title);
        cx.emit(AcpThreadEvent::TitleUpdated);
    }

    /// Takes ownership of a child session. A session ID that is already registered
    /// keeps its existing thread. Callers must not register this session or one of its
    /// ancestors, since the registry holds children strongly.
    pub fn register_subagent(&mut self, subagent: Entity<AcpThread>, cx: &mut Context<Self>) {
        let session_id = subagent.read(cx).session_id().clone();
        if self.subagents.contains_key(&session_id) {
            return;
        }
        self.subagents.insert(session_id.clone(), subagent);
        cx.emit(AcpThreadEvent::SubagentSpawned(session_id));
    }

    pub fn subagent(&self, session_id: &acp_v2::SessionId) -> Option<&Entity<AcpThread>> {
        self.subagents.get(session_id)
    }

    pub fn subagents(&self) -> impl Iterator<Item = &Entity<AcpThread>> {
        self.subagents.values()
    }
}
