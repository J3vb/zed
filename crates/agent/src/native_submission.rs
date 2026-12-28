use super::{
    NativeAgentConnection, NativeCancellation, NativeCompletion, NativeExecution, NativeRetryAction,
};
use acp_thread::{AcpThread, ClientUserMessageId};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result, anyhow};
use futures::FutureExt as _;
use futures::channel::oneshot;
use gpui::{App, Entity, Task};

impl NativeAgentConnection {
    pub fn send_and_wait_for_completion(
        &self,
        thread: Entity<AcpThread>,
        content: Vec<acp_v2::ContentBlock>,
        cx: &mut App,
    ) -> Task<Result<acp_v2::StopReason>> {
        let session_id = thread.read(cx).session_id().clone();
        let (receipt, completion) = self.submit_native(session_id, Some(content.clone()), cx);
        let submission =
            thread.update(cx, |thread, cx| thread.submit_receipt(content, receipt, cx));
        cx.spawn(async move |_cx| {
            if submission.await?.is_none() {
                return Ok(acp_v2::StopReason::Cancelled);
            }
            completion.await?.map_err(|error| anyhow!("{error:#}"))
        })
    }

    pub(super) fn submit_native(
        &self,
        session_id: acp_v2::SessionId,
        content: Option<Vec<acp_v2::ContentBlock>>,
        cx: &mut App,
    ) -> (Task<Result<acp_v2::PromptResponse>>, NativeCompletion) {
        let (completion_sender, completion_receiver) = oneshot::channel();
        let completion = completion_receiver.shared();
        if let Some(content) = &content
            && let Err(error) = acp_thread::AgentConnection::validate_prompt_content(self, content)
        {
            return (Task::ready(Err(error)), completion);
        }

        // Subscribe before spawning so cancellation also fences receipts that
        // have not yet been polled. A later submission gets a fresh subscription.
        let Some(mut cancellation) = self
            .0
            .read(cx)
            .sessions
            .get(&session_id)
            .map(|session| session.pending_cancellation.receiver())
        else {
            return (Task::ready(Err(anyhow!("Session not found"))), completion);
        };
        let agent = self.0.downgrade();
        let driver_completion = completion.clone();
        let receipt = cx.spawn(async move |cx| {
            let acceptance = async move {
                // Recheck after each wait: another queued submission may have accepted
                // a successor while this one was waiting for the previous driver.
                loop {
                    let previous = agent.update(cx, |agent, _cx| -> Result<_> {
                        let session = agent
                            .sessions
                            .get_mut(&session_id)
                            .context("Session not found")?;
                        let Some(execution) = &mut session.execution else {
                            return Ok(None);
                        };
                        if execution.completion.peek().is_some() {
                            return Ok(None);
                        }
                        if let Some(sender) = execution.cancellation.take()
                            && sender
                                .send(NativeCancellation::InterruptedByFollowUp)
                                .is_err()
                        {
                            log::debug!("Native execution already completed");
                        }
                        Ok(Some(execution.completion.clone()))
                    })??;
                    let Some(previous) = previous else {
                        break;
                    };
                    if let Err(error) = previous
                        .await
                        .context("Previous native execution was released")?
                    {
                        log::debug!("Previous native execution failed: {error:#}");
                    }
                }

                cx.update(|cx| -> Result<_> {
                    let (acp_thread, thread, previous_execution) =
                        agent.read_with(cx, |agent, _cx| {
                            let session = agent
                                .sessions
                                .get(&session_id)
                                .context("Session not found")?;
                            Ok::<_, anyhow::Error>((
                                session
                                    .acp_thread
                                    .upgrade()
                                    .context("Session was released")?,
                                session.thread.clone(),
                                session.execution.as_ref().map(|execution| {
                                    (execution.message_id.clone(), execution.retry_action.clone())
                                }),
                            ))
                        })??;
                    let (message_id, retry_action) = if let Some(content) = content {
                        let message_id = ClientUserMessageId::new();
                        let retry_action = agent.read_with(cx, |agent, cx| {
                            let project_state = agent
                                .session_project_state(&session_id)
                                .context("Project state not found for session")?;
                            anyhow::Ok(NativeRetryAction::for_prompt(
                                content.clone(),
                                project_state,
                                cx,
                            ))
                        })??;
                        let source = if matches!(retry_action, NativeRetryAction::Compact) {
                            Vec::new()
                        } else {
                            content
                        };
                        let path_style = thread.read(cx).project().read(cx).path_style(cx);
                        thread.update(cx, |thread, cx| {
                            thread.prepare_local_turn(cx);
                            // The receipt needs a retained rewind target, but a command
                            // must not enter provider history until preparation succeeds.
                            let history_content = match &retry_action {
                                NativeRetryAction::Prompt(content) => content.clone(),
                                _ => Vec::new(),
                            };
                            thread.push_acp_user_block(
                                message_id.clone(),
                                history_content,
                                path_style,
                                cx,
                            )
                        })?;
                        acp_thread.update(cx, |thread, cx| {
                            thread.upsert_local_user_message(message_id.clone(), source, cx)
                        })?;
                        (message_id, Some(retry_action))
                    } else {
                        let previous_execution = previous_execution
                            .filter(|(id, _retry_action)| thread.read(cx).has_user_message(id));
                        let message_id = previous_execution
                            .as_ref()
                            .map(|(id, _retry_action)| id.clone())
                            .or_else(|| thread.read(cx).last_user_message_id())
                            .context("No user message to retry")?;
                        let retry_action =
                            previous_execution.and_then(|(_id, retry_action)| retry_action);
                        thread.update(cx, |thread, cx| thread.prepare_local_turn(cx));
                        (message_id, retry_action)
                    };
                    let (cancellation_sender, cancellation_receiver) = oneshot::channel();
                    let driver = Self::drive_execution(
                        agent.clone(),
                        session_id.clone(),
                        thread,
                        acp_thread.downgrade(),
                        message_id.clone(),
                        retry_action.clone(),
                        cancellation_receiver,
                        completion_sender,
                        cx,
                    );
                    agent.update(cx, |agent, _cx| -> Result<()> {
                        let session = agent
                            .sessions
                            .get_mut(&session_id)
                            .context("Session not found")?;
                        session.execution = Some(NativeExecution {
                            _driver: driver,
                            message_id: message_id.clone(),
                            retry_action,
                            cancellation: Some(cancellation_sender),
                            completion: driver_completion,
                        });
                        Ok(())
                    })??;
                    acp_thread.update(cx, |thread, cx| {
                        thread.update_session_state(
                            acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                            cx,
                        )
                    })?;
                    Ok(acp_v2::PromptResponse::new(message_id.message_id()))
                })
            };
            futures::pin_mut!(acceptance);
            futures::select_biased! {
                cancelled = cancellation.changed().fuse() => {
                    cancelled.context("Session was released")?;
                    Err(acp_thread::SubmissionCancelled.into())
                },
                response = acceptance.fuse() => response,
            }
        });
        (receipt, completion)
    }
}
