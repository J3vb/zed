use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, ElicitationStatus, ForegroundActivity,
    SubmissionTransport, ThreadStatus, TokenUsage,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::Context;
use std::sync::Arc;
use std::time::{Duration, Instant};

impl AcpThread {
    pub fn status(&self) -> ThreadStatus {
        match self.foreground_activity() {
            ForegroundActivity::Unconfirmed | ForegroundActivity::Unknown => {
                ThreadStatus::Unconfirmed
            }
            ForegroundActivity::Idle => ThreadStatus::Idle,
            ForegroundActivity::Running | ForegroundActivity::RequiresAction => {
                ThreadStatus::Generating
            }
        }
    }

    /// Whether the agent reports this session's foreground state, rather than Zed
    /// deriving it from its own prompt turns.
    pub fn uses_reported_activity(&self) -> bool {
        !matches!(
            self.submissions.transport(),
            SubmissionTransport::Completion
        )
    }

    pub fn foreground_state(&self) -> Option<&acp_v2::StateUpdate> {
        self.activity.state()
    }

    /// The work the agent reported as running independently of foreground work in its latest
    /// state snapshot. `None` means the agent hasn't reported it, not that nothing is running.
    pub fn background_work(&self) -> Option<&[acp_v2::BackgroundWork]> {
        self.foreground_state()?.background()
    }

    pub fn mark_activity_unconfirmed(&mut self, cx: &mut Context<Self>) {
        if self.uses_reported_activity()
            && !self.received_session_state
            && self.activity.generation() == 0
        {
            self.activity.mark_unconfirmed();
            cx.emit(AcpThreadEvent::StatusChanged);
            cx.notify();
        }
    }

    /// Distinguishes a received snapshot from the default Idle used by new sessions.
    pub fn has_received_session_state(&self) -> bool {
        self.received_session_state
    }

    /// Restores the outcomes a subagent reported before it was saved, each with the entry
    /// count when it was reported, after its entries have been replayed. The last one is
    /// also its current state, unless entries followed it, as when Zed quit mid-run.
    pub fn restore_subagent_outcomes(
        &mut self,
        outcomes: Vec<(usize, acp_v2::StateUpdate)>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.subagent_association.is_some(),
            "Session is not a subagent"
        );
        let current = outcomes
            .last()
            .filter(|(entry_count, _)| *entry_count == self.entries.len())
            .map(|(_, state)| state.clone());
        self.subagent_outcomes = outcomes;
        match current {
            Some(state) => self.update_session_state(state, cx),
            None => {
                cx.notify();
                Ok(())
            }
        }
    }

    /// The first idle state this subagent reported after the entry at `entry_ix` arrived.
    pub fn subagent_outcome_after(&self, entry_ix: usize) -> Option<&acp_v2::StateUpdate> {
        self.subagent_outcomes
            .iter()
            .find(|(entry_count, _)| *entry_count > entry_ix)
            .map(|(_, state)| state)
    }

    /// The last idle state this subagent reported for the run covering entries `start..=end`:
    /// after the entry at `start` arrived and before any entry after `end`. A retry reports
    /// again within the same run, so its outcome replaces the one it retried.
    pub fn subagent_outcome_between(
        &self,
        start: usize,
        end: usize,
    ) -> Option<&acp_v2::StateUpdate> {
        self.subagent_outcomes
            .iter()
            .rev()
            .find(|(entry_count, _)| *entry_count > start && *entry_count <= end + 1)
            .map(|(_, state)| state)
    }

    pub fn foreground_activity(&self) -> ForegroundActivity {
        self.activity.phase()
    }

    pub fn activity_generation(&self) -> u64 {
        self.activity.generation()
    }

    pub fn reported_activity_output_tokens(&self) -> Option<u64> {
        self.reported_usage
            .filter(|usage| usage.activity_generation == self.activity.generation())
            .map(|usage| usage.output_tokens)
    }

    pub fn activity_started_at(&self) -> Option<Instant> {
        self.activity.started_at()
    }

    pub fn activity_duration(&self) -> Option<Duration> {
        self.activity.duration()
    }

    pub fn had_error(&self) -> bool {
        self.had_error
    }

    pub fn local_execution_error(&self) -> Option<&Arc<anyhow::Error>> {
        self.local_execution_error.as_ref()
    }

    pub fn report_local_execution_error(
        &mut self,
        error: Arc<anyhow::Error>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        anyhow::ensure!(
            self.uses_reported_activity(),
            "Session does not report foreground state"
        );
        let reported_error = error
            .downcast_ref::<acp_v2::Error>()
            .cloned()
            .unwrap_or_else(|| {
                let mut reported_error = acp_v2::Error::internal_error();
                reported_error.message = error.to_string();
                reported_error
            });
        self.local_execution_error = Some(error);
        self.update_session_state(
            acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new().stop_reason(
                acp_v2::StopReason::Error(acp_v2::ErrorStopReason::new().error(reported_error)),
            )),
            cx,
        )
    }

    pub fn is_waiting_for_confirmation(&self) -> bool {
        if self.uses_reported_activity() {
            return self.foreground_activity() == ForegroundActivity::RequiresAction;
        }
        self.has_pending_turn_action()
    }

    pub(super) fn has_pending_turn_action(&self) -> bool {
        if self
            .permission_requests
            .values()
            .any(|request| request.generic_request().is_some())
        {
            return true;
        }
        for entry in self.entries.iter().rev() {
            match entry {
                AgentThreadEntry::UserMessage(_) => return false,
                AgentThreadEntry::ToolCall(call)
                    if call
                        .authorization_id()
                        .is_some_and(|id| self.permission_request(id).is_some()) =>
                {
                    return true;
                }
                AgentThreadEntry::Elicitation(elicitation_id)
                    if self.elicitations.elicitation(elicitation_id).is_some_and(
                        |(_, elicitation)| {
                            matches!(elicitation.status, ElicitationStatus::Pending { .. })
                        },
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

    pub fn token_usage(&self) -> Option<&TokenUsage> {
        self.token_usage.as_ref()
    }
}
