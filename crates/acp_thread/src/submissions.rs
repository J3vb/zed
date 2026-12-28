use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, ElicitationStatus, MessageIdentity, Submission,
    SubmissionCancelled, SubmissionDisconnected, SubmissionId, SubmissionRecord,
    SubmissionResponse, SubmissionState, SubmissionTransport, ThreadStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result, anyhow};
use futures::FutureExt;
use futures::channel::oneshot;
use gpui::{AsyncApp, Context, WeakEntity};
use std::sync::Arc;
use util::ResultExt;

impl AcpThread {
    pub fn submission(&self, id: SubmissionId) -> Option<&SubmissionRecord> {
        self.submissions.get(id)
    }

    pub fn latest_submission_id(&self) -> Option<SubmissionId> {
        self.submissions.latest_id()
    }

    pub fn has_unsettled_submissions(&self) -> bool {
        self.submissions.has_unsettled()
    }

    pub fn recoverable_submissions(
        &self,
    ) -> impl Iterator<Item = (SubmissionId, &SubmissionRecord)> {
        self.submissions.recoverable()
    }

    pub fn is_observation_closed(&self) -> bool {
        self.activity.observation_closed()
    }

    pub fn is_idle_for_retention(&self) -> bool {
        self.status() == ThreadStatus::Idle
            && !self.has_unsettled_submissions()
            && self.recoverable_submissions().next().is_none()
            && self.permission_requests.is_empty()
            && !self.entries.iter().any(|entry| match entry {
                AgentThreadEntry::Elicitation(id) => {
                    self.elicitations
                        .elicitation(id)
                        .is_some_and(|(_, elicitation)| {
                            matches!(elicitation.status, ElicitationStatus::Pending { .. })
                        })
                }
                _ => false,
            })
    }

    pub fn forget_submission(&mut self, id: SubmissionId, cx: &mut Context<Self>) {
        if self.submissions.forget(id) {
            cx.emit(AcpThreadEvent::SubmissionUpdated(id));
            cx.notify();
        }
    }

    pub fn save_failed_prompt(
        &mut self,
        content: Vec<acp_v2::ContentBlock>,
        error: &anyhow::Error,
        cx: &mut Context<Self>,
    ) {
        let id = self.register_submission(content.into(), cx);
        self.submissions
            .settle(id, SubmissionState::Failed(format!("{error:#}").into()));
    }

    /// Ends receipt and cancellation observations without declaring remote execution stopped.
    pub fn handle_connection_lost(&mut self, cx: &mut Context<Self>) {
        let was_observable = self.activity.ensure_observable().is_ok();
        self.activity.close_observation();
        self.invalidate_live_state(cx);
        let changed = self.submissions.disconnect();
        if !changed.is_empty() {
            for id in changed {
                cx.emit(AcpThreadEvent::SubmissionUpdated(id));
            }
            cx.notify();
        }
        if was_observable {
            cx.emit(AcpThreadEvent::ConnectionLost);
            cx.notify();
        }
    }

    pub fn prepare_session_close(&mut self, cx: &mut Context<Self>) {
        self.cancel_generic_permission_requests(cx);
        let pending_receipt_ids = self.submissions.pending_receipt_ids().collect::<Vec<_>>();
        if pending_receipt_ids.is_empty() {
            return;
        }
        // Prompt receipts may follow successful close. Pin only those already pending:
        // a rejected close must not extend this retention to later submissions.
        let (sender, received) = oneshot::channel();
        let mut sender = Some(sender);
        let subscription = cx.subscribe_self(move |this, event, _cx| {
            if matches!(event, AcpThreadEvent::SubmissionUpdated(_))
                && !pending_receipt_ids.iter().any(|id| {
                    this.submissions
                        .get(*id)
                        .is_some_and(|record| matches!(record.state, SubmissionState::Pending))
                })
                && let Some(sender) = sender.take()
                && sender.send(()).is_err()
            {
                log::debug!("Receipt retention observer was dropped");
            }
        });
        let thread = cx.entity();
        cx.spawn(async move |_, _| {
            let _subscription = subscription;
            let _thread = thread;
            if let Err(error) = received.await {
                log::debug!("Receipt retention ended before settlement: {error}");
            }
        })
        .detach();
    }

    pub fn handle_session_closed(&mut self, cx: &mut Context<Self>) {
        // Close confirms stopping without inventing an Idle snapshot or ending receipts.
        self.activity.finish_close();
        self.invalidate_live_state(cx);
        self.cancel_generic_permission_requests(cx);
        self.cancel_outstanding_elicitations(cx);
        for subagent in self.subagents.values() {
            subagent.update(cx, |subagent, cx| subagent.handle_session_closed(cx));
        }
        cx.notify();
    }

    fn invalidate_live_state(&mut self, cx: &mut Context<Self>) {
        if matches!(
            self.submissions.transport(),
            SubmissionTransport::AgentOwned
        ) && let Some(association) = &mut self.subagent_association
        {
            association.can_cancel = false;
        }
        if self.uses_reported_activity() && self.foreground_activity().is_active() {
            self.clear_session_state(cx).log_err();
        }
    }

    pub(super) fn register_submission(
        &mut self,
        content: Arc<[acp_v2::ContentBlock]>,
        cx: &mut Context<Self>,
    ) -> SubmissionId {
        let id = self.submissions.register(content);
        cx.emit(AcpThreadEvent::SubmissionUpdated(id));
        cx.notify();
        id
    }

    pub(super) fn observe_submission_echo(
        &mut self,
        message_id: &acp_v2::MessageId,
        cx: &mut Context<Self>,
    ) {
        for id in self.submissions.observe_echo(message_id) {
            cx.emit(AcpThreadEvent::SubmissionUpdated(id));
        }
        cx.notify();
    }

    pub(super) fn track_submission(
        &mut self,
        id: SubmissionId,
        applied: Option<oneshot::Sender<bool>>,
        cx: &mut Context<Self>,
        complete: impl 'static
        + AsyncFnOnce(
            WeakEntity<Self>,
            &mut AsyncApp,
        ) -> Result<Option<SubmissionResponse>>,
    ) -> Submission {
        let (sender, receiver) = oneshot::channel();
        let (disconnect_sender, disconnect_receiver) = self
            .submissions
            .receipt_transport()
            .is_some()
            .then(oneshot::channel::<()>)
            .unzip();
        let task = cx.spawn(async move |this, cx| {
            let response = {
                let response = complete(this.clone(), cx);
                futures::pin_mut!(response);
                if let Some(disconnected) = disconnect_receiver {
                    match futures::future::select(response, disconnected).await {
                        futures::future::Either::Left((response, _)) => response,
                        futures::future::Either::Right(_) => Err(anyhow!(SubmissionDisconnected)),
                    }
                } else {
                    response.await
                }
            };
            let response = match response {
                Err(error) if error.is::<SubmissionCancelled>() => Ok(None),
                response => response,
            };
            let update = this.update(cx, |this, cx| {
                if this.submissions.receipt_transport().is_some()
                    && response.as_ref().err().is_some_and(|error| {
                        error.is::<SubmissionDisconnected>()
                            || error
                                .downcast_ref::<agent_client_protocol::Error>()
                                .is_some_and(|error| {
                                    agent_client_protocol::is_incoming_transport_closed(error)
                                        || agent_client_protocol::is_connection_terminated(error)
                                })
                    })
                {
                    this.handle_connection_lost(cx);
                }
                let state = match &response {
                    Ok(Some(SubmissionResponse::Accepted(receipt))) => {
                        let echoed = this.entries.iter().any(|entry| {
                            matches!(entry, AgentThreadEntry::UserMessage(message)
                                if matches!(&message.identity, MessageIdentity::Keyed(id) if id == &receipt.message_id))
                        });
                        SubmissionState::Accepted { receipt: receipt.clone(), echoed }
                    }
                    Ok(Some(SubmissionResponse::LegacyCompleted(_))) => SubmissionState::Completed,
                    Ok(None) => SubmissionState::Cancelled,
                    Err(error) => SubmissionState::Failed(format!("{error:#}").into()),
                };
                let changed = this.submissions.settle(id, state);
                if let Some(applied) = applied
                    && applied.send(response.is_ok()).is_err()
                {
                    log::debug!("Receipt transport ended before application acknowledgement");
                }
                // The thread owns settlement even when the response observer has gone away.
                if let Err(Err(error)) = sender.send(response) {
                    log::debug!("Submission observer was dropped: {error:#}");
                }
                if changed {
                    cx.emit(AcpThreadEvent::SubmissionUpdated(id));
                    cx.notify();
                }
            });
            if let Err(error) = update {
                log::debug!("Submission thread was released: {error:#}");
            }
        });
        self.submissions.track(id, task, disconnect_sender);
        Submission::new(
            id,
            async move {
                receiver
                    .await
                    .context("Submission ended before its response was delivered")?
            }
            .boxed(),
        )
    }
}
