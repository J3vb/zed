use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, ContextCompactionStatus, ForegroundActivity,
    IdleSleepPrevention, RequestPermissionOutcome, ToolCallStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use agent_settings::AgentSettings;
use anyhow::{Context as _, Result, anyhow};
use gpui::{AppContext, Context, Task};
use settings::Settings;
use util::ResultExt;

impl AcpThread {
    /// Receipt sessions wait for reported Idle without withdrawing pending prompt RPCs.
    pub fn cancel(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        match self.request_cancellation(RequestPermissionOutcome::Cancelled, cx) {
            Ok(task) => task,
            Err(error) => Task::ready(Err(error)),
        }
    }

    /// Asks the agent to stop one tool call, without cancelling the rest of the session's work.
    pub fn cancel_tool_call(
        &self,
        tool_call_id: &acp_v2::ToolCallId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        // The agent must only receive `tool_call/cancel` for a tool call that advertises it.
        let Some((_, call)) = self.tool_call(tool_call_id) else {
            return Task::ready(Err(anyhow!("Unknown tool call")));
        };
        if !call.can_cancel() {
            return Task::ready(Err(anyhow!("This tool call cannot be stopped")));
        }
        self.connection
            .cancel_tool_call(self.session_id(), tool_call_id, cx)
    }

    /// Asks the agent to stop an agent-run terminal's process. Its output stays available.
    pub fn cancel_terminal(
        &self,
        terminal_id: &acp_v2::TerminalId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        // The agent must only receive `terminal/cancel` for a terminal that advertises it.
        if !self
            .terminals
            .get(terminal_id)
            .is_some_and(|terminal| terminal.read(cx).can_cancel())
        {
            return Task::ready(Err(anyhow!("This terminal cannot be stopped")));
        }
        self.connection
            .cancel_terminal(self.session_id(), terminal_id, cx)
    }

    pub(super) fn request_cancellation(
        &mut self,
        permission_outcome: RequestPermissionOutcome,
        cx: &mut Context<Self>,
    ) -> Result<Task<Result<()>>> {
        anyhow::ensure!(
            self.subagent_association
                .as_ref()
                .is_none_or(|association| association.can_cancel),
            "This subagent's parent does not allow cancelling it"
        );
        self.flush_streaming_text(cx);
        if self.uses_reported_activity() {
            self.activity.ensure_observable()?;
            if self.foreground_activity() != ForegroundActivity::Idle
                || self.has_unsettled_submissions()
            {
                self.connection.cancel(self.session_id(), cx)?;
                if self.activity.in_progress()
                    && !self.connection.answers_permission_requests_on_cancel()
                {
                    self.mark_foreground_tool_calls_cancelled(cx);
                }
            }
            if self.connection.answers_permission_requests_on_cancel() {
                if self.subagent_association.is_some() {
                    // The subagents RFD has a cancelled subagent answer all of its permission
                    // requests, including the tool-call ones a v1 subagent makes.
                    let request_ids = self.permission_requests.keys().copied().collect::<Vec<_>>();
                    for id in request_ids {
                        self.cancel_permission_request(id, cx);
                    }
                } else {
                    self.cancel_generic_permission_requests(cx);
                }
            }
            let receiver = self.activity.wait_for_idle()?;
            let Some(receiver) = receiver else {
                return Ok(Task::ready(Ok(())));
            };
            return Ok(cx.spawn(async move |_, _| {
                receiver
                    .await
                    .context("Agent connection lost before cancellation was confirmed")
            }));
        }
        // A v1 parent can act on a child's results after its own prompt response. An
        // explicit stop still names the parent; starting a new prompt is not such a stop.
        if self.running_turn.is_some()
            || (matches!(permission_outcome, RequestPermissionOutcome::Cancelled)
                && self.connection.announces_subagents()
                && !self.subagents.is_empty())
        {
            self.connection.cancel(self.session_id(), cx)?;
        }
        self.cancel_outstanding_elicitations(cx);

        let Some(turn) = self.running_turn.take() else {
            let request_ids = self.permission_requests.keys().copied().collect::<Vec<_>>();
            for id in request_ids {
                self.cancel_permission_request_with_outcome(id, permission_outcome.clone(), cx);
            }
            return Ok(Task::ready(Ok(())));
        };
        self.shrink_message_source_capacity(turn.first_entry_index);
        self.mark_pending_entries_as_canceled(permission_outcome, cx);
        self.set_foreground_state(
            acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
            cx,
        );
        cx.emit(AcpThreadEvent::StatusChanged);

        // Wait for the send task to complete
        Ok(cx.background_spawn(async move {
            turn.send_task.await;
            Ok(())
        }))
    }

    pub(super) fn update_idle_sleep_prevention(&mut self, cx: &mut Context<Self>) {
        if !AgentSettings::get_global(cx).prevent_idle_sleep
            || self.foreground_activity() != ForegroundActivity::Running
        {
            self.idle_sleep_prevention = IdleSleepPrevention::Inactive;
            return;
        }

        if !matches!(self.idle_sleep_prevention, IdleSleepPrevention::Inactive) {
            return;
        }

        let acquisition = cx.prevent_idle_sleep("Agent thread in progress");
        self.idle_sleep_prevention = IdleSleepPrevention::Acquiring {
            _task: cx.spawn(async move |thread, cx| {
                let result = acquisition.await;
                thread
                    .update(cx, |thread, _| {
                        thread.idle_sleep_prevention = match result {
                            Ok(guard) => IdleSleepPrevention::Active { _guard: guard },
                            Err(error) => {
                                log::error!("Failed to prevent idle sleep: {error:#}");
                                IdleSleepPrevention::Failed
                            }
                        };
                    })
                    .log_err();
            }),
        };
    }

    pub(super) fn cleanup_local_turn(
        &mut self,
        reason: &acp_v2::StopReason,
        is_same_turn: bool,
        cx: &mut Context<Self>,
    ) {
        match reason {
            acp_v2::StopReason::Cancelled
            | acp_v2::StopReason::MaxTokens
            | acp_v2::StopReason::Error(_)
                if is_same_turn =>
            {
                self.cancel_pending_turn_entries(cx);
            }
            acp_v2::StopReason::Refusal => {
                self.had_error = true;
                if is_same_turn {
                    self.cancel_generic_permission_requests(cx);
                }
                if let Some((user_message_index, _)) = self.last_user_message() {
                    // Completed tool output makes this a tool-result refusal, not a
                    // refusal of the user's prompt, so its history must be retained.
                    let has_completed_tool_output = self.entries.iter()
                        .skip(user_message_index + 1)
                        .any(|entry| matches!(entry, AgentThreadEntry::ToolCall(call)
                            if call.status() == ToolCallStatus::Completed && call.raw_output.is_some()));
                    if !has_completed_tool_output {
                        self.truncate_entries(user_message_index, cx);
                    }
                }
            }
            _ => {}
        }
    }

    pub(super) fn cancel_pending_turn_entries(&mut self, cx: &mut Context<Self>) {
        self.mark_pending_entries_as_canceled(RequestPermissionOutcome::Cancelled, cx);
        self.cancel_outstanding_elicitations(cx);
    }

    pub fn cancel_local_actions(
        &mut self,
        outcome: RequestPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        self.mark_pending_entries_as_canceled(outcome.clone(), cx);
        let request_ids = self.permission_requests.keys().copied().collect::<Vec<_>>();
        for id in request_ids {
            self.cancel_permission_request_with_outcome(id, outcome.clone(), cx);
        }
        self.cancel_outstanding_elicitations(cx);
    }

    pub(super) fn mark_foreground_tool_calls_cancelled(&mut self, cx: &mut Context<Self>) {
        let background = self
            .activity
            .state()
            .and_then(|state| state.background())
            .unwrap_or_default();
        for (index, entry) in self
            .entries
            .iter_mut()
            .enumerate()
            .skip(self.activity.first_entry_index())
        {
            let AgentThreadEntry::ToolCall(call) = entry else {
                continue;
            };
            if matches!(
                call.underlying_status(),
                ToolCallStatus::Pending | ToolCallStatus::InProgress | ToolCallStatus::Paused
            ) && !background.iter().any(|item| match item {
                acp_v2::BackgroundWork::ToolCall(item) => item.tool_call_id == call.id,
                acp_v2::BackgroundWork::Terminal(item) => call
                    .terminals()
                    .any(|terminal| terminal.read(cx).id() == &item.terminal_id),
                _ => false,
            }) {
                // This is a display hint. The next reported status replaces it.
                call.set_local_status(ToolCallStatus::Canceled);
                cx.emit(AcpThreadEvent::EntryUpdated(index));
                cx.notify();
            }
        }
    }

    fn mark_pending_entries_as_canceled(
        &mut self,
        permission_outcome: RequestPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let mut canceled_requests = Vec::new();
        for (ix, entry) in self.entries.iter_mut().enumerate() {
            match entry {
                AgentThreadEntry::ToolCall(call) => {
                    let cancel = matches!(
                        call.status(),
                        ToolCallStatus::Pending
                            | ToolCallStatus::WaitingForConfirmation
                            | ToolCallStatus::InProgress
                    );
                    if cancel {
                        call.set_local_status(ToolCallStatus::Canceled);
                        if let Some(id) = call.authorization.take() {
                            canceled_requests.push(id);
                        }
                        cx.emit(AcpThreadEvent::EntryUpdated(ix));
                    }
                }
                AgentThreadEntry::ContextCompaction(compaction) => {
                    if compaction.status == ContextCompactionStatus::InProgress {
                        compaction.status = ContextCompactionStatus::Canceled;
                        cx.emit(AcpThreadEvent::EntryUpdated(ix));
                    }
                }
                _ => {}
            }
        }
        for id in canceled_requests {
            self.resolve_permission_request(id, permission_outcome.clone(), cx);
        }
        self.cancel_generic_permission_requests(cx);
    }

    pub fn cancel_outstanding_elicitations(&mut self, cx: &mut Context<Self>) {
        for ix in 0..self.entries.len() {
            let Some(AgentThreadEntry::Elicitation(elicitation_id)) = self.entries.get(ix) else {
                continue;
            };
            if let Some(change) = self.elicitations.cancel_elicitation_by_id(elicitation_id) {
                Self::emit_elicitation_change(ix, elicitation_id, change, cx);
            }
        }
    }
}
