use super::{
    AgentMessageContent, NativeAgentConnection, SubagentHandle, SubagentOutcome, Thread,
    TokenUsageUpdated,
};
use acp_thread::TokenUsageRatio;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result, anyhow};
use futures::FutureExt as _;
use futures::channel::oneshot;
use gpui::{App, AsyncApp, Entity, Task, WeakEntity};
use itertools::Itertools;
use util::ResultExt;

pub struct NativeSubagentHandle {
    pub(super) session_id: acp_v2::SessionId,
    pub(super) parent_thread: WeakEntity<Thread>,
    pub(super) subagent_thread: Entity<Thread>,
    pub(super) acp_thread: Entity<acp_thread::AcpThread>,
}

impl NativeSubagentHandle {
    pub(super) fn new(
        session_id: acp_v2::SessionId,
        subagent_thread: Entity<Thread>,
        acp_thread: Entity<acp_thread::AcpThread>,
        parent_thread_entity: Entity<Thread>,
    ) -> Self {
        NativeSubagentHandle {
            session_id,
            subagent_thread,
            parent_thread: parent_thread_entity.downgrade(),
            acp_thread,
        }
    }
}

impl SubagentHandle for NativeSubagentHandle {
    fn id(&self) -> acp_v2::SessionId {
        self.session_id.clone()
    }

    fn num_entries(&self, cx: &App) -> usize {
        self.acp_thread.read(cx).entries().len()
    }

    fn send(&self, message: String, cx: &AsyncApp) -> Task<Result<String>> {
        let thread = self.subagent_thread.clone();
        let acp_thread = self.acp_thread.clone();
        let subagent_session_id = self.session_id.clone();
        let parent_thread = self.parent_thread.clone();

        cx.spawn(async move |cx| {
            let (task, token_limit_rx, _subscription) = cx.update(|cx| {
                parent_thread
                    .update(cx, |parent_thread, _cx| {
                        parent_thread.register_running_subagent(thread.downgrade())
                    })
                    .ok();

                let ratio_before_prompt = thread
                    .read(cx)
                    .latest_token_usage()
                    .map_or(TokenUsageRatio::Normal, |usage| usage.ratio());
                let (token_limit_tx, token_limit_rx) = oneshot::channel();
                let mut token_limit_tx = Some(token_limit_tx);
                let subscription = cx.subscribe(
                    &thread,
                    move |thread, event: &TokenUsageUpdated, cx| {
                        if !thread.read(cx).auto_compaction_enabled(cx)
                            && event.0.as_ref().is_some_and(|usage| usage.ratio() > ratio_before_prompt)
                            && let Some(sender) = token_limit_tx.take()
                        {
                            sender.send(()).ok();
                        }
                    },
                );
                let task = match acp_thread.read(cx).connection().clone().into_any()
                    .downcast::<NativeAgentConnection>()
                {
                    Ok(connection) => connection.send_and_wait_for_completion(
                        acp_thread.clone(), vec![message.into()], cx,
                    ),
                    Err(_) => Task::ready(Err(anyhow!("Subagent connection is not native"))),
                };
                (task, token_limit_rx, subscription)
            });

            let mut task = task.fuse();
            let response = futures::select_biased! {
                response = task => response,
                _ = token_limit_rx.fuse() => {
                    if thread.read_with(cx, |thread, _| thread.is_turn_complete()) {
                        task.await
                    } else {
                        thread.update(cx, |thread, cx| thread.request_cancel(cx)).await;
                        // Let the run report its own idle state first, so this run's outcome
                        // reported below comes after it.
                        task.await.log_err();
                        Err(anyhow!(
                            "The agent is nearing the end of its context window and has been \
                             stopped. You can prompt the thread again to have the agent wrap up \
                             or hand off its work."
                        ))
                    }
                }
            };
            let discard_partial_output = matches!(
                &response,
                Ok(acp_v2::StopReason::Cancelled | acp_v2::StopReason::Refusal)
            );
            let response_stop_reason = response.as_ref().ok().cloned();
            let result = match response {
                Ok(reason) => match reason {
                    acp_v2::StopReason::Cancelled => Err(anyhow!("User canceled")),
                    acp_v2::StopReason::MaxTokens => Err(anyhow!("The agent reached the maximum number of tokens.")),
                    acp_v2::StopReason::MaxTurnRequests => Err(anyhow!("The agent reached the maximum number of allowed requests between user turns. Try prompting again.")),
                    acp_v2::StopReason::Refusal => Err(anyhow!("The agent refused to process that prompt. Try again.")),
                    acp_v2::StopReason::Error(reason) => Err(match reason.error {
                        Some(error) => anyhow::Error::new(*error),
                        None => anyhow!("Native agent stopped with an error"),
                    }),
                    acp_v2::StopReason::EndTurn => thread.read_with(cx, |thread, _cx| {
                        thread
                            .last_message()
                            .and_then(|message| {
                                let content = message.as_agent_message()?
                                    .content
                                    .iter()
                                    .filter_map(|content| match content {
                                        AgentMessageContent::Text(text) => Some(text.as_str()),
                                        _ => None,
                                    })
                                    .join("\n\n");
                                if content.is_empty() {
                                    None
                                } else {
                                    Some(content)
                                }
                            })
                            .context("No response from subagent")
                    }),
                    _ => Err(anyhow!("Native subagent returned an unsupported stop reason")),
                },
                Err(error) => Err(error),
            };

            parent_thread
                .update(cx, |parent_thread, cx| {
                    parent_thread.unregister_running_subagent(&subagent_session_id, cx)
                })
                .ok();

            let result = if discard_partial_output {
                result
            } else {
                result.map_err(|error| {
                    let partial_output = thread.read_with(cx, |thread, _| thread.subagent_partial_output());
                    if partial_output.is_empty() {
                        anyhow!("{error:#}")
                    } else {
                        anyhow!("{error:#}\n\nPartial subagent output (last 3 messages, up to 4096 characters each):\n\n{partial_output}")
                    }
                })
            };

            // The run's own idle state only says how the model stopped. Report the verdict
            // the parent's tool call gets, so the subagent's cards agree with it.
            let stop_reason = match (&result, response_stop_reason) {
                (Ok(_), Some(reason))
                | (
                    Err(_),
                    Some(
                        reason @ (acp_v2::StopReason::Cancelled
                        | acp_v2::StopReason::MaxTokens
                        | acp_v2::StopReason::MaxTurnRequests
                        | acp_v2::StopReason::Refusal),
                    ),
                ) => reason,
                (result, _) => {
                    let mut error = acp_v2::Error::internal_error();
                    error.message = match result {
                        Ok(_) => "The subagent stopped without a reason".to_string(),
                        Err(error) => error.to_string(),
                    };
                    acp_v2::StopReason::Error(acp_v2::ErrorStopReason::new().error(error))
                }
            };
            cx.update(|cx| {
                let entry_count = acp_thread.read(cx).entries().len();
                thread.update(cx, |thread, cx| {
                    thread.record_subagent_outcome(
                        SubagentOutcome {
                            entry_count,
                            stop_reason: stop_reason.clone(),
                        },
                        cx,
                    )
                });
                acp_thread.update(cx, |acp_thread, cx| {
                    acp_thread.update_session_state(
                        acp_v2::StateUpdate::Idle(
                            acp_v2::IdleStateUpdate::new().stop_reason(stop_reason),
                        ),
                        cx,
                    )
                })
            })
            .log_err();

            result
        })
    }
}
