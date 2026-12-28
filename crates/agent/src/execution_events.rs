use super::{
    ElicitationRequest, FOLLOW_UP_PERMISSION_DENIED_OPTION_ID, NativeAgent, NativeAgentConnection,
    NativeCancellation, NativeRetryAction, SubagentOutcome, Thread, ThreadEvent,
    ToolCallAuthorization,
};
use acp_thread::{AcpThread, ClientUserMessageId};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result, anyhow};
use futures::channel::{mpsc, oneshot};
use futures::{FutureExt as _, StreamExt as _};
use gpui::{App, AppContext, Entity, Task, WeakEntity};
use std::sync::Arc;
use util::ResultExt;

impl NativeAgentConnection {
    pub(super) fn drive_execution(
        agent: WeakEntity<NativeAgent>,
        session_id: acp_v2::SessionId,
        thread: Entity<Thread>,
        acp_thread: WeakEntity<AcpThread>,
        message_id: ClientUserMessageId,
        retry_action: Option<NativeRetryAction>,
        cancellation: oneshot::Receiver<NativeCancellation>,
        completion: oneshot::Sender<std::result::Result<acp_v2::StopReason, Arc<anyhow::Error>>>,
        cx: &App,
    ) -> Task<()> {
        cx.spawn(async move |cx| {
            let execution = cx.spawn({
                let agent = agent.clone();
                async move |cx| {
                    let task = cx.update(|cx| -> Result<_> {
                        let connection = NativeAgentConnection(
                            agent.upgrade().context("Native agent was released")?,
                        );
                        Ok(connection.execute_retry_action(session_id, message_id, retry_action, cx))
                    })?;
                    task.await
                }
            });
            let mut execution = execution.fuse();
            let result = futures::select_biased! {
                cancellation = cancellation.fuse() => {
                    let cancellation = cancellation.unwrap_or(NativeCancellation::Cancelled);
                    let model_started = !thread.read_with(cx, |thread, _cx| thread.is_turn_complete());
                    // Tools may ignore cancellation. Their native cleanup must not
                    // delay the bridge's Stop event or the next accepted prompt.
                    thread.update(cx, |thread, cx| thread.cancel(cx)).detach();
                    if model_started {
                        // Drain cancellation updates (including compaction terminalization)
                        // before publishing Idle or allowing another submission to insert.
                        if let Err(error) = execution.await {
                            log::debug!("Native cancellation drain: {error:#}");
                        }
                    } else {
                        drop(execution);
                    }
                    acp_thread.update(cx, |thread, cx| {
                        thread.cancel_local_actions(match cancellation {
                            NativeCancellation::InterruptedByFollowUp =>
                                acp_thread::RequestPermissionOutcome::InterruptedByFollowUp,
                            NativeCancellation::Cancelled =>
                                acp_thread::RequestPermissionOutcome::Cancelled,
                        }, cx);
                    }).log_err();
                    Ok(acp_v2::StopReason::Cancelled)
                },
                result = execution => result,
            };
            if result.is_err() {
                acp_thread.update(cx, |thread, cx| {
                    thread.cancel_local_actions(acp_thread::RequestPermissionOutcome::Cancelled, cx);
                }).log_err();
                thread.update(cx, |thread, cx| thread.cancel(cx)).detach();
            }
            let result = match result {
                Ok(reason) => acp_thread
                    .update(cx, |thread, cx| thread.finish_local_turn(reason.clone(), cx))
                    .and_then(|()| {
                        acp_thread.update(cx, |thread, cx| {
                            thread.update_session_state(
                                acp_v2::StateUpdate::Idle(
                                    acp_v2::IdleStateUpdate::new().stop_reason(reason.clone()),
                                ),
                                cx,
                            )
                        })
                    })
                    .and_then(|result| result)
                    .map(|()| reason),
                Err(error) => {
                    if let Err(finish_error) = acp_thread.update(cx, |thread, cx| {
                        thread.finish_local_turn(acp_v2::ErrorStopReason::new().into(), cx)
                    }) {
                        log::error!("Native error cleanup: {finish_error:#}");
                    }
                    Err(error)
                }
            };
            let result = match result {
                Ok(reason) => Ok(reason),
                Err(error) => {
                    let error = Arc::new(error);
                    acp_thread.update(cx, |thread, cx| {
                        thread.report_local_execution_error(error.clone(), cx)
                    }).and_then(|result| result).log_err();
                    Err(error)
                }
            };
            // Save a subagent's outcome on its thread too, so reopening it shows the latest
            // run, including a retry from the subagent's own view. When the parent's tool
            // call drives the run, `NativeSubagentHandle::send` replaces this with its verdict.
            if thread.read_with(cx, |thread, _| thread.is_subagent()) {
                let outcome = acp_thread
                    .read_with(cx, |acp_thread, _| match acp_thread.foreground_state() {
                        Some(acp_v2::StateUpdate::Idle(idle)) => Some(SubagentOutcome {
                            entry_count: acp_thread.entries().len(),
                            stop_reason: idle.stop_reason.clone()?,
                        }),
                        _ => None,
                    })
                    .ok()
                    .flatten();
                if let Some(outcome) = outcome {
                    thread.update(cx, |thread, cx| thread.record_subagent_outcome(outcome, cx));
                }
            }
            if completion.send(result).is_err() {
                log::debug!("Native completion observer was dropped");
            }
        })
    }

    pub(super) fn run_turn(
        &self,
        session_id: acp_v2::SessionId,
        cx: &mut App,
        f: impl 'static
        + FnOnce(Entity<Thread>, &mut App) -> Result<mpsc::UnboundedReceiver<Result<ThreadEvent>>>,
    ) -> Task<Result<acp_v2::StopReason>> {
        let Some((thread, acp_thread)) = self.0.update(cx, |agent, _cx| {
            let session = agent.sessions.get(&session_id)?;
            Some((session.thread.clone(), session.acp_thread.clone()))
        }) else {
            log::error!("Session not found in run_turn: {}", session_id);
            return Task::ready(Err(anyhow!("Session not found")));
        };
        log::debug!("Found session for: {}", session_id);

        let response_stream = match f(thread, cx) {
            Ok(stream) => stream,
            Err(err) => return Task::ready(Err(err)),
        };
        Self::handle_thread_events(response_stream, acp_thread, Some(self.0.downgrade()), cx)
    }

    pub(super) fn handle_thread_events(
        mut events: mpsc::UnboundedReceiver<Result<ThreadEvent>>,
        acp_thread: WeakEntity<AcpThread>,
        connection: Option<WeakEntity<NativeAgent>>,
        cx: &App,
    ) -> Task<Result<acp_v2::StopReason>> {
        cx.spawn(async move |cx| {
            // Handle response stream and forward to session.acp_thread
            while let Some(result) = events.next().await {
                match result {
                    Ok(event) => {
                        log::trace!("Received completion event: {:?}", event);

                        match event {
                            ThreadEvent::UserMessage(message) => {
                                let content = message.content.iter().cloned()
                                    .map(acp_v2::ContentBlock::from)
                                    .collect::<Vec<_>>();
                                acp_thread.update(cx, |thread, cx| {
                                    thread.upsert_local_user_message(message.id, content, cx)
                                })??;
                            }
                            ThreadEvent::AgentText(text) => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.push_assistant_content_block(text.into(), false, cx)
                                })?;
                            }
                            ThreadEvent::AgentThinking(text) => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.push_assistant_content_block(text.into(), true, cx)
                                })?;
                            }
                            ThreadEvent::ToolCallAuthorization(ToolCallAuthorization {
                                tool_call,
                                options,
                                response,
                                context: _,
                                kind,
                            }) => {
                                let outcome_task = acp_thread.update(cx, |thread, cx| {
                                    thread.request_tool_call_update_authorization(
                                        tool_call, options, kind, cx,
                                    )
                                })??;
                                cx.background_spawn(async move {
                                    let outcome = match outcome_task.await {
                                        acp_thread::RequestPermissionOutcome::Selected(outcome) => outcome,
                                        acp_thread::RequestPermissionOutcome::InterruptedByFollowUp => {
                                            acp_thread::SelectedPermissionOutcome::new(
                                                acp_v2::PermissionOptionId::new(
                                                    FOLLOW_UP_PERMISSION_DENIED_OPTION_ID,
                                                ),
                                                acp_v2::PermissionOptionKind::RejectOnce,
                                            )
                                        }
                                        acp_thread::RequestPermissionOutcome::Cancelled => return,
                                    };
                                    response
                                        .send(outcome)
                                        .map_err(|_| anyhow!("authorization receiver was dropped"))
                                        .log_err();
                                })
                                .detach();
                            }
                            ThreadEvent::ToolCallAuthorizationResolved {
                                tool_call_id,
                                outcome,
                            } => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.authorize_tool_call(tool_call_id, outcome, cx);
                                })?;
                            }
                            ThreadEvent::Elicitation(ElicitationRequest {
                                tool_call_id,
                                message,
                                schema,
                                response,
                            }) => {
                                let request_result = acp_thread.update(cx, |thread, cx| {
                                    let scope = acp_v2::ElicitationSessionScope::new(
                                        thread.session_id().clone(),
                                    )
                                    .tool_call_id(tool_call_id);
                                    let request = acp_v2::CreateElicitationRequest::new(
                                        acp_v2::ElicitationFormMode::new(scope, schema),
                                        message,
                                    );
                                    thread.request_elicitation(request, cx)
                                })?;
                                match request_result {
                                    Ok(response_task) => {
                                        cx.background_spawn(async move {
                                            let elicitation_response = response_task.await;
                                            response
                                                .send(elicitation_response)
                                                .map_err(|_| {
                                                    anyhow!("elicitation receiver was dropped")
                                                })
                                                .log_err();
                                        })
                                        .detach();
                                    }
                                    Err(error) => {
                                        log::error!("Failed to request elicitation: {error:?}");
                                        // Resolve the tool's pending request so it
                                        // doesn't hang waiting on a form that will
                                        // never render.
                                        response
                                            .send(acp_v2::CreateElicitationResponse::new(
                                                acp_v2::ElicitationAction::Cancel,
                                            ))
                                            .ok();
                                    }
                                }
                            }
                            ThreadEvent::ToolCallUpdate(update) => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.update_tool_call(update, cx)
                                })??;
                            }
                            ThreadEvent::Retry(status) => {
                                if acp_thread::refusal_fallback_model_from_meta(&status.meta)
                                    .is_some()
                                {
                                    if let Some(connection) = &connection {
                                        cx.update(|cx| {
                                            connection.update(cx, |agent, _| {
                                                agent.models.notify_model_selection_changed();
                                            }).log_err();
                                        });
                                    }
                                }
                                acp_thread.update(cx, |thread, cx| {
                                    thread.update_retry_status(status, cx)
                                })?;
                            }
                            ThreadEvent::ContextCompaction(compaction) => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.push_context_compaction(compaction, cx);
                                })?;
                            }
                            ThreadEvent::ContextCompactionUpdate(update) => {
                                acp_thread.update(cx, |thread, cx| {
                                    thread.update_context_compaction(update, cx);
                                })?;
                            }
                            ThreadEvent::Stop(stop_reason) => {
                                log::debug!("Assistant message complete: {:?}", stop_reason);
                                return Ok(stop_reason);
                            }
                        }
                    }
                    Err(e) => {
                        log::error!("Error in model response stream: {:?}", e);
                        return Err(e);
                    }
                }
            }

            log::debug!("Response stream completed");
            anyhow::Ok(acp_v2::StopReason::EndTurn)
        })
    }
}
