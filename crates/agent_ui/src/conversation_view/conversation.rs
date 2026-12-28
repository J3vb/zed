use super::*;

impl ProfileProvider for Entity<agent::Thread> {
    fn profile_id(&self, cx: &App) -> AgentProfileId {
        self.read(cx).profile().clone()
    }

    fn set_profile(&self, profile_id: AgentProfileId, cx: &mut App) {
        self.update(cx, |thread, cx| {
            // Apply the profile and let the thread swap to its default model.
            thread.set_profile(profile_id, cx);
        });
    }

    fn profiles_supported(&self, cx: &App) -> bool {
        self.read(cx)
            .model()
            .is_some_and(|model| model.supports_tools())
    }

    fn model_selected(&self, cx: &App) -> bool {
        self.read(cx).model().is_some()
    }

    fn pick_profile(&self, profile_id: AgentProfileId, thread_only: bool, cx: &mut App) {
        self.update(cx, |thread, cx| {
            if thread_only {
                thread.mark_thread_only(cx);
            }
            thread.set_profile(profile_id, cx);
            thread.save_default_profile(cx);
        });
    }

    fn is_restricted(&self, cx: &App) -> bool {
        project::trusted_worktrees::TrustedWorktrees::has_restricted_worktrees(
            &self.read(cx).project().read(cx).worktree_store(),
            cx,
        )
    }

    fn profile_downgraded(&self, cx: &App) -> bool {
        self.read(cx).profile_was_downgraded()
    }
}

#[derive(Default)]
pub(crate) struct Conversation {
    pub(super) threads: HashMap<acp_v2::SessionId, Entity<AcpThread>>,
    pub(super) permission_requests: IndexMap<acp_v2::SessionId, Vec<PermissionRequestId>>,
    pub(super) permission_selections:
        HashMap<PermissionRequestId, thread_view::PermissionSelection>,
    pub(super) elicitation_requests: IndexMap<acp_v2::SessionId, Vec<ElicitationEntryId>>,
    pub(super) subscriptions: Vec<Subscription>,
    pub(super) updated_at: Option<Instant>,
}

impl Conversation {
    pub fn register_thread(&mut self, thread: Entity<AcpThread>, cx: &mut Context<Self>) {
        let thread_state = thread.read(cx);
        let session_id = thread_state.session_id().clone();
        for request in thread_state.pending_permission_requests() {
            self.add_permission_request(&session_id, &request.id);
        }
        // A hosted thread can already be waiting for input before its first view opens.
        for entry in thread_state.entries() {
            if let AgentThreadEntry::Elicitation(id) = entry
                && let Some((_, request)) = thread_state.elicitation(id)
                && matches!(request.status, ElicitationStatus::Pending { .. })
            {
                self.elicitation_requests
                    .entry(session_id.clone())
                    .or_default()
                    .push(id.clone());
            }
        }

        let subscription = cx.subscribe(&thread, {
            let session_id = session_id.clone();
            move |this, _thread, event, cx| {
                match event {
                    AcpThreadEvent::NoticesUpdated => return,
                    AcpThreadEvent::ToolAuthorizationRequested(id) => {
                        this.add_permission_request(&session_id, id);
                        cx.notify();
                    }
                    AcpThreadEvent::ToolAuthorizationReceived(id) => {
                        this.permission_selections.remove(id);
                        if let Some(requests) = this.permission_requests.get_mut(&session_id) {
                            requests.retain(|request_id| request_id != id);
                            if requests.is_empty() {
                                this.permission_requests.shift_remove(&session_id);
                            }
                        }
                        cx.notify();
                    }
                    AcpThreadEvent::ElicitationRequested(id) => {
                        this.elicitation_requests
                            .entry(session_id.clone())
                            .or_default()
                            .push(id.clone());
                    }
                    AcpThreadEvent::ElicitationResponded(id) => {
                        if let Some(elicitations) = this.elicitation_requests.get_mut(&session_id) {
                            elicitations.retain(|elicitation_id| elicitation_id != id);
                            if elicitations.is_empty() {
                                this.elicitation_requests.shift_remove(&session_id);
                            }
                        }
                    }
                    AcpThreadEvent::NewEntry
                    | AcpThreadEvent::ActivityConfirmedIdle
                    | AcpThreadEvent::StatusChanged
                    | AcpThreadEvent::SubmissionUpdated(_)
                    | AcpThreadEvent::TitleUpdated
                    | AcpThreadEvent::TokenUsageUpdated(_)
                    | AcpThreadEvent::EntryUpdated(_)
                    | AcpThreadEvent::EntriesRemoved(_)
                    | AcpThreadEvent::Retry(_)
                    | AcpThreadEvent::SubagentSpawned(_)
                    | AcpThreadEvent::SubagentAssociationUpdated
                    | AcpThreadEvent::Stopped { .. }
                    | AcpThreadEvent::Error
                    | AcpThreadEvent::ConnectionLost
                    | AcpThreadEvent::LoadError(_)
                    | AcpThreadEvent::PromptCapabilitiesUpdated
                    | AcpThreadEvent::Refusal
                    | AcpThreadEvent::AvailableCommandsUpdated(_)
                    | AcpThreadEvent::ModeUpdated(_)
                    | AcpThreadEvent::ConfigOptionsUpdated(_)
                    | AcpThreadEvent::WorkingDirectoriesUpdated
                    | AcpThreadEvent::PromptUpdated => {}
                }
                this.updated_at = Some(Instant::now());
            }
        });
        self.subscriptions.push(subscription);
        self.threads.insert(session_id, thread);
        cx.notify();
    }

    pub(super) fn set_permission_choice(
        &mut self,
        session_id: &acp_v2::SessionId,
        request_id: PermissionRequestId,
        index: usize,
        cx: &mut Context<Self>,
    ) {
        if self
            .permission_request(session_id, request_id, cx)
            .and_then(PermissionRequest::legacy_options)
            .is_none()
        {
            return;
        }
        self.permission_selections
            .insert(request_id, thread_view::PermissionSelection::Choice(index));
        cx.notify();
    }

    pub(super) fn toggle_permission_pattern(
        &mut self,
        session_id: &acp_v2::SessionId,
        request_id: PermissionRequestId,
        pattern_index: usize,
        cx: &mut Context<Self>,
    ) {
        let Some(PermissionOptions::DropdownWithPatterns { patterns, .. }) = self
            .permission_request(session_id, request_id, cx)
            .and_then(PermissionRequest::legacy_options)
        else {
            return;
        };
        if pattern_index >= patterns.len() {
            return;
        }
        match self.permission_selections.get_mut(&request_id) {
            Some(selection @ thread_view::PermissionSelection::SelectedPatterns(_)) => {
                selection.toggle_pattern(pattern_index);
                if !selection.has_any_checked_patterns() {
                    self.permission_selections.remove(&request_id);
                }
            }
            _ => {
                self.permission_selections.insert(
                    request_id,
                    thread_view::PermissionSelection::SelectedPatterns(vec![pattern_index]),
                );
            }
        }
        cx.notify();
    }

    fn add_permission_request(
        &mut self,
        session_id: &acp_v2::SessionId,
        request_id: &PermissionRequestId,
    ) {
        let requests = self
            .permission_requests
            .entry(session_id.clone())
            .or_default();
        if !requests.contains(request_id) {
            requests.push(*request_id);
        }
    }

    pub(super) fn permission_request<'a>(
        &'a self,
        session_id: &acp_v2::SessionId,
        request_id: PermissionRequestId,
        cx: &'a App,
    ) -> Option<&'a PermissionRequest> {
        self.threads
            .get(session_id)?
            .read(cx)
            .permission_request(request_id)
    }

    pub(super) fn pending_permission_request_for_session<'a>(
        &'a self,
        session_id: &acp_v2::SessionId,
        cx: &'a App,
    ) -> Option<&'a PermissionRequest> {
        self.permission_requests
            .get(session_id)?
            .iter()
            .find_map(|id| self.permission_request(session_id, *id, cx))
    }

    pub(super) fn pending_permission_request<'a>(
        &'a self,
        session_id: &acp_v2::SessionId,
        cx: &'a App,
    ) -> Option<(acp_v2::SessionId, &'a PermissionRequest)> {
        if self
            .threads
            .get(session_id)?
            .read(cx)
            .parent_session_id()
            .is_some()
        {
            return Some((
                session_id.clone(),
                self.pending_permission_request_for_session(session_id, cx)?,
            ));
        }
        self.permission_requests.keys().find_map(|session_id| {
            Some((
                session_id.clone(),
                self.pending_permission_request_for_session(session_id, cx)?,
            ))
        })
    }

    pub fn pending_tool_call<'a>(
        &'a self,
        session_id: &acp_v2::SessionId,
        cx: &'a App,
    ) -> Option<(acp_v2::SessionId, acp_v2::ToolCallId, &'a PermissionOptions)> {
        let (result_session_id, request) = self.pending_permission_request(session_id, cx)?;
        Some((
            result_session_id,
            request.legacy_tool_call_id()?.clone(),
            request.legacy_options()?,
        ))
    }

    pub(crate) fn thread(&self, session_id: &acp_v2::SessionId) -> Option<&Entity<AcpThread>> {
        self.threads.get(session_id)
    }

    pub fn subagents_awaiting_permission(&self, cx: &App) -> Vec<(acp_v2::SessionId, usize)> {
        self.permission_requests
            .iter()
            .filter_map(|(session_id, _)| {
                let thread = self.threads.get(session_id)?;
                let count = self.pending_tool_call_count_for_session(session_id, cx);
                if thread.read(cx).parent_session_id().is_some() && count > 0 {
                    Some((session_id.clone(), count))
                } else {
                    None
                }
            })
            .collect()
    }

    /// Returns the first pending tool call request for exactly `session_id`.
    /// Unlike `pending_tool_call`, this does not use the global FIFO pending
    /// request for non-subagent sessions.
    pub fn pending_tool_call_for_session(
        &self,
        session_id: &acp_v2::SessionId,
        cx: &App,
    ) -> Option<acp_v2::ToolCallId> {
        Some(
            self.pending_permission_request_for_session(session_id, cx)?
                .legacy_tool_call_id()?
                .clone(),
        )
    }

    pub fn pending_tool_call_count_for_session(
        &self,
        session_id: &acp_v2::SessionId,
        cx: &App,
    ) -> usize {
        self.permission_requests
            .get(session_id)
            .map(|ids| {
                ids.iter()
                    .filter(|id| {
                        self.permission_request(session_id, **id, cx)
                            .is_some_and(|request| request.legacy_tool_call_id().is_some())
                    })
                    .count()
            })
            .unwrap_or(0)
    }

    pub fn respond_to_elicitation(
        &mut self,
        session_id: acp_v2::SessionId,
        elicitation_id: ElicitationEntryId,
        response: acp_v2::CreateElicitationResponse,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let thread = self.threads.get(&session_id)?.clone();
        thread.update(cx, |thread, cx| {
            thread.respond_to_elicitation(&elicitation_id, response, cx);
        });
        Some(())
    }

    pub fn authorize_pending_tool_call(
        &mut self,
        session_id: &acp_v2::SessionId,
        kind: acp_v2::PermissionOptionKind,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let (authorize_session_id, request) = self.pending_permission_request(session_id, cx)?;
        let option = permission_option_for_action(request.legacy_options()?, kind)?;
        self.authorize_permission_request(
            authorize_session_id,
            request.id,
            SelectedPermissionOutcome::new(option.option_id.clone(), option.kind.clone()),
            cx,
        );
        Some(())
    }

    pub fn authorize_with_granularity(
        &mut self,
        session_id: acp_v2::SessionId,
        request_id: PermissionRequestId,
        is_allow: bool,
        cx: &mut Context<Self>,
    ) -> Option<()> {
        let request = self.permission_request(&session_id, request_id, cx)?;
        let outcome = resolve_outcome_from_selection(
            request.legacy_options()?,
            self.permission_selections.get(&request_id),
            is_allow,
        )?;
        self.authorize_permission_request(session_id, request_id, outcome, cx);
        Some(())
    }

    #[cfg(test)]
    pub(super) fn authorize_tool_call(
        &mut self,
        session_id: acp_v2::SessionId,
        tool_call_id: acp_v2::ToolCallId,
        outcome: SelectedPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self
            .threads
            .get(&session_id)
            .and_then(|thread| thread.read(cx).permission_request_for_tool(&tool_call_id))
        else {
            return;
        };
        self.authorize_permission_request(session_id, request.id, outcome, cx);
    }

    pub fn authorize_permission_request(
        &mut self,
        session_id: acp_v2::SessionId,
        request_id: PermissionRequestId,
        outcome: SelectedPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(&session_id) else {
            return;
        };
        if thread
            .read(cx)
            .permission_request(request_id)
            .and_then(PermissionRequest::legacy_options)
            .is_none()
        {
            return;
        }
        let agent_telemetry_id = thread.read(cx).connection().telemetry_id();
        let session_id = thread.read(cx).session_id().clone();

        telemetry::event!(
            "Agent Tool Call Authorized",
            agent = agent_telemetry_id,
            session = session_id,
            option = outcome.option_kind
        );

        thread.update(cx, |thread, cx| {
            thread.authorize_permission_request(request_id, outcome, cx);
        });
        cx.notify();
    }

    pub(super) fn select_permission_option(
        &mut self,
        session_id: &acp_v2::SessionId,
        request_id: PermissionRequestId,
        option_id: acp_v2::PermissionOptionId,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(session_id) else {
            return;
        };
        thread.update(cx, |thread, cx| {
            thread.select_permission_option(request_id, option_id, cx);
        });
        cx.notify();
    }

    pub(super) fn cancel_permission_request(
        &mut self,
        session_id: &acp_v2::SessionId,
        request_id: PermissionRequestId,
        cx: &mut Context<Self>,
    ) {
        let Some(thread) = self.threads.get(session_id) else {
            return;
        };
        thread.update(cx, |thread, cx| {
            thread.cancel_permission_request(request_id, cx);
        });
        cx.notify();
    }

    pub(super) fn set_work_dirs(&mut self, work_dirs: PathList, cx: &mut Context<Self>) {
        for thread in self.threads.values() {
            thread.update(cx, |thread, cx| {
                thread.set_work_dirs(work_dirs.clone(), cx);
            });
        }
    }
}
