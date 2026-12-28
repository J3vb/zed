use super::*;

impl AcpThread {
    #[cfg(any(test, feature = "test-support"))]
    pub fn send_raw(
        &mut self,
        message: &str,
        cx: &mut Context<Self>,
    ) -> BoxFuture<'static, Result<Option<acp_v1::PromptResponse>>> {
        let submission = self.send(vec![message.into()], cx);
        async move {
            match submission.await? {
                Some(SubmissionResponse::LegacyCompleted(response)) => Ok(Some(response)),
                None => Ok(None),
                Some(SubmissionResponse::Accepted(_)) => {
                    Err(anyhow!("Use send to observe receipt-driven submissions"))
                }
            }
        }
        .boxed()
    }

    pub fn send(
        &mut self,
        message: Vec<acp_v2::ContentBlock>,
        cx: &mut Context<Self>,
    ) -> Submission {
        self.submit(message, true, cx)
    }

    /// Sends a prompt without displaying a user-message bubble for it.
    /// This is used for native slash commands (e.g. `/compact`) that run a turn
    /// which produces its own thread entry (like the compaction summary). The
    /// typed command isn't sent to the model as an ordinary user turn.
    pub fn send_command(
        &mut self,
        message: Vec<acp_v2::ContentBlock>,
        cx: &mut Context<Self>,
    ) -> Submission {
        self.submit(message, false, cx)
    }

    pub(super) fn submit(
        &mut self,
        message: Vec<acp_v2::ContentBlock>,
        push_user_message: bool,
        cx: &mut Context<Self>,
    ) -> Submission {
        let id = self.register_submission(message.clone().into(), cx);
        match self.submissions.transport().clone() {
            SubmissionTransport::Receipt(submissions) => {
                let request = submissions.submit(message, cx);
                self.track_receipt_submission(id, request, cx)
            }
            SubmissionTransport::Completion => self.send_inner(id, message, push_user_message, cx),
            SubmissionTransport::AgentOwned => self.reject_agent_owned_submission(id, cx),
        }
    }

    fn reject_agent_owned_submission(
        &mut self,
        id: SubmissionId,
        cx: &mut Context<Self>,
    ) -> Submission {
        self.track_submission(id, None, cx, async move |_, _| {
            Err(anyhow!(
                "The agent owns this session, so it does not accept prompts"
            ))
        })
    }

    pub fn submit_receipt(
        &mut self,
        content: Vec<acp_v2::ContentBlock>,
        request: impl Into<ReceiptSubmission>,
        cx: &mut Context<Self>,
    ) -> Submission {
        let id = self.register_submission(content.into(), cx);
        self.track_receipt_submission(id, request.into(), cx)
    }

    fn track_receipt_submission(
        &mut self,
        id: SubmissionId,
        request: ReceiptSubmission,
        cx: &mut Context<Self>,
    ) -> Submission {
        let ReceiptSubmission { response, applied } = request;
        self.track_submission(id, applied, cx, async move |_, _| {
            Ok(Some(SubmissionResponse::Accepted(response.await?)))
        })
    }

    pub fn upsert_local_user_message(
        &mut self,
        id: ClientUserMessageId,
        content: Vec<acp_v2::ContentBlock>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let previous_entry_count = self.entries.len();
        let location = self.keyed_message_location(MessageKind::User, id.message_id(), cx)?;
        let language_registry = self.project.read(cx).languages().clone();
        let path_style = self.project.read(cx).path_style(cx);
        let Some(AgentThreadEntry::UserMessage(message)) =
            self.entries.get_mut(location.entry_index())
        else {
            return Err(anyhow!("user message disappeared during preparation"));
        };
        message.client_id = Some(id);
        message.is_optimistic = false;
        message
            .content
            .replace_prompt(content, &language_registry, path_style, cx);
        self.emit_message_update(location, previous_entry_count, cx);
        cx.notify();
        Ok(())
    }

    pub fn finish_local_turn(&mut self, reason: acp_v2::StopReason, cx: &mut Context<Self>) {
        self.flush_streaming_text(cx);
        self.cleanup_local_turn(&reason, true, cx);
    }

    pub fn validate_prompt_content(&self, content: &[acp_v2::ContentBlock]) -> Result<()> {
        self.connection.validate_prompt_content(content)
    }

    fn send_inner(
        &mut self,
        id: SubmissionId,
        message: Vec<acp_v2::ContentBlock>,
        push_user_message: bool,
        cx: &mut Context<Self>,
    ) -> Submission {
        let request = acp_v2::PromptRequest::new(self.session_id().clone(), message);
        if let Err(error) = self.validate_prompt_content(&request.prompt) {
            return self.track_submission(id, None, cx, async move |_, _| Err(error));
        }
        let language_registry = self.project.read(cx).languages().clone();
        let path_style = self.project.read(cx).path_style(cx);
        let mut block = MessageContent::default();
        for chunk in &request.prompt {
            block.append_prompt(chunk.clone(), &language_registry, path_style, cx);
        }
        let client_user_message_ids = self.connection.client_user_message_ids(cx);
        let client_id = client_user_message_ids
            .as_ref()
            .map(|client_user_message_ids| client_user_message_ids.new_id());

        self.run_turn(id, cx, async move |this, cx| {
            if push_user_message {
                this.update(cx, |this, cx| {
                    this.push_entry(
                        AgentThreadEntry::UserMessage(UserMessage {
                            identity: MessageIdentity::Legacy(None),
                            meta: None,
                            client_id: client_id.clone(),
                            is_optimistic: true,
                            content: block,
                            indented: false,
                        }),
                        cx,
                    );
                })
                .ok();
            }

            this.update(cx, |this, cx| {
                if let (Some(prompt), Some(client_id)) = (client_user_message_ids, client_id) {
                    prompt.prompt(client_id, request, cx)
                } else {
                    this.connection.prompt(request, cx)
                }
            })?
            .await
        })
    }

    pub fn can_retry(&self, cx: &App) -> bool {
        let supports_retry = match self.submissions.transport() {
            SubmissionTransport::Receipt(submissions) => submissions.supports_retry(),
            SubmissionTransport::Completion => {
                self.connection.retry(self.session_id(), cx).is_some()
            }
            SubmissionTransport::AgentOwned => false,
        };
        supports_retry
            && self
                .submissions
                .latest_id()
                .and_then(|id| self.submissions.get(id))
                .is_none_or(|submission| self.validate_prompt_content(&submission.content).is_ok())
    }

    pub fn retry(&mut self, cx: &mut Context<Self>) -> Submission {
        let content = self
            .submissions
            .latest_id()
            .and_then(|id| self.submissions.get(id))
            .map(|submission| submission.content.clone())
            .unwrap_or_default();
        let id = self.register_submission(content.clone(), cx);
        if let Err(error) = self.validate_prompt_content(&content) {
            return self.track_submission(id, None, cx, async move |_, _| Err(error));
        }
        match self.submissions.transport() {
            SubmissionTransport::Receipt(submissions) => {
                let request = submissions.retry(cx);
                return self.track_receipt_submission(id, request, cx);
            }
            SubmissionTransport::AgentOwned => {
                return self.reject_agent_owned_submission(id, cx);
            }
            SubmissionTransport::Completion => {}
        }
        self.run_turn(id, cx, async move |this, cx| {
            this.update(cx, |this, cx| {
                this.connection
                    .retry(this.session_id(), cx)
                    .map(|retry| retry.run(cx))
            })?
            .context("retrying a session is not supported")?
            .await
        })
    }

    pub(super) fn run_turn(
        &mut self,
        id: SubmissionId,
        cx: &mut Context<Self>,
        f: impl 'static + AsyncFnOnce(WeakEntity<Self>, &mut AsyncApp) -> Result<acp_v1::PromptResponse>,
    ) -> Submission {
        let cancel_task = match self
            .request_cancellation(RequestPermissionOutcome::InterruptedByFollowUp, cx)
        {
            Ok(task) => task,
            Err(error) => return self.track_submission(id, None, cx, async move |_, _| Err(error)),
        };
        self.clear_completed_plan_entries(cx);
        self.had_error = false;
        self.local_execution_error = None;

        let (tx, rx) = oneshot::channel();

        self.turn_id += 1;
        let turn_id = self.turn_id;
        // A continuation can extend the trailing entry rather than create a new one.
        let first_entry_index = self.entries.len().saturating_sub(1);
        self.running_turn = Some(RunningTurn {
            id: turn_id,
            first_entry_index,
            send_task: cx.spawn(async move |this, cx| {
                let response = match cancel_task.await {
                    Ok(()) => f(this, cx).await,
                    Err(error) => Err(error),
                };
                if let Err(Err(error)) = tx.send(response) {
                    log::debug!("Legacy submission observer was released: {error:#}");
                }
            }),
        });
        self.set_foreground_state(
            acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
            cx,
        );
        cx.emit(AcpThreadEvent::StatusChanged);

        let completion = async move |thread: WeakEntity<Self>, cx: &mut AsyncApp| {
            let response = rx.await;

            thread.update(cx, |this, cx| {
                if this.turn_id == turn_id && this.parent_session_id.is_none() {
                    this.project
                        .update(cx, |project, cx| project.set_agent_location(None, cx));
                }

                let is_same_turn = this
                    .running_turn
                    .as_ref()
                    .is_some_and(|turn| turn_id == turn.id);

                // If the user submitted a follow up message, running_turn might
                // already point to a different turn. Therefore we only want to
                // take the task if it's the same turn. We do this before the
                // dropped-tx guard below so the panel exits its generating
                // state even when the send_task is cancelled before tx.send().
                if is_same_turn {
                    this.running_turn.take();
                    this.set_foreground_state(
                        acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                        cx,
                    );
                }

                if this.turn_id == turn_id {
                    this.shrink_message_source_capacity(first_entry_index);
                }

                let Ok(response) = response else {
                    if is_same_turn {
                        cx.emit(AcpThreadEvent::StatusChanged);
                    }
                    // tx dropped, just return
                    return Ok(None);
                };

                if this.turn_id != turn_id {
                    return response.map(Some);
                }

                match response {
                    Ok(r) => {
                        this.flush_streaming_text(cx);

                        if r.stop_reason == acp_v1::StopReason::MaxTokens {
                            if is_same_turn {
                                cx.emit(AcpThreadEvent::StatusChanged);
                            }
                            this.had_error = true;
                            cx.emit(AcpThreadEvent::Error);
                            log::error!("Max tokens reached. Usage: {:?}", this.token_usage);

                            let exceeded_max_output_tokens =
                                this.token_usage.as_ref().is_some_and(|u| {
                                    u.max_output_tokens
                                        .is_some_and(|max| u.output_tokens >= max)
                                });

                            if exceeded_max_output_tokens {
                                log::error!(
                                    "Max output tokens reached. Usage: {:?}",
                                    this.token_usage
                                );
                            } else {
                                log::error!("Max tokens reached. Usage: {:?}", this.token_usage);
                            }
                            this.cleanup_local_turn(
                                &acp_v2::StopReason::MaxTokens,
                                is_same_turn,
                                cx,
                            );
                            return Err(anyhow!(MaxOutputTokensError));
                        }

                        if let Some(reason) = stop_reason_from_v1(&r.stop_reason) {
                            this.cleanup_local_turn(&reason, is_same_turn, cx);
                        }
                        if r.stop_reason == acp_v1::StopReason::Refusal {
                            cx.emit(AcpThreadEvent::Refusal);
                        }

                        if is_same_turn {
                            cx.emit(AcpThreadEvent::StatusChanged);
                        }
                        let stop_reason = stop_reason_from_v1(&r.stop_reason);
                        this.set_foreground_state(
                            acp_v2::StateUpdate::Idle(
                                acp_v2::IdleStateUpdate::new().stop_reason(stop_reason.clone()),
                            ),
                            cx,
                        );
                        cx.emit(AcpThreadEvent::Stopped {
                            activity_generation: this.activity.generation(),
                            activity_duration: this.activity.duration(),
                            stop_reason,
                        });
                        Ok(Some(r))
                    }
                    Err(e) => {
                        if is_same_turn {
                            cx.emit(AcpThreadEvent::StatusChanged);
                        }
                        this.flush_streaming_text(cx);
                        if is_same_turn {
                            this.cancel_pending_turn_entries(cx);
                        }
                        this.had_error = true;
                        cx.emit(AcpThreadEvent::Error);
                        log::error!("Error in run turn: {:?}", e);
                        Err(e)
                    }
                }
            })?
        };
        self.track_submission(id, None, cx, async move |thread, cx| {
            Ok(completion(thread, cx)
                .await?
                .map(SubmissionResponse::LegacyCompleted))
        })
    }
}
