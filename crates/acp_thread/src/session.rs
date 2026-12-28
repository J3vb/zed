use super::{
    AcpThread, AcpThreadEvent, AgentConnection, AgentSessionInfo, AgentThreadEntry,
    AssistantMessageChunk, ClientUserMessageId, ElicitationStatus, LoadError, RewindTarget,
    SessionSubmissions, SubmissionTransport, subagents,
};
use action_log::ActionLog;
use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result};
use feature_flags::{AcpBetaFeatureFlag, FeatureFlagAppExt as _};
use gpui::{Context, Entity, SharedString};
use project::Project;
use std::rc::Rc;
use ui::App;
use util::ResultExt;
use util::path_list::PathList;

impl AcpThread {
    /// Marks an ACP subagent session, whose work its parent agent owns. Zed cannot
    /// submit prompts to it, and its foreground state is unconfirmed until the agent
    /// reports one.
    pub fn agent_owned(mut self) -> Self {
        self.submissions = SessionSubmissions::new(SubmissionTransport::AgentOwned);
        self.activity.mark_unconfirmed();
        self.subagent_association = Some(subagents::SubagentAssociation::default());
        self
    }

    /// Marks a subagent session whose parent runs in Zed, such as a native subagent. Unlike
    /// `agent_owned`, Zed still submits its prompts.
    pub fn set_subagent_association(&mut self, association: subagents::SubagentAssociation) {
        self.subagent_association = Some(association);
    }

    pub fn subagent_association(&self) -> Option<&subagents::SubagentAssociation> {
        self.subagent_association.as_ref()
    }

    pub fn update_subagent_association(
        &mut self,
        update: &acp_v2::SubagentUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let association = self
            .subagent_association
            .as_mut()
            .context("Session is not an ACP subagent")?;
        association.apply(update);
        cx.emit(AcpThreadEvent::SubagentAssociationUpdated);
        cx.notify();
        Ok(())
    }

    /// Discards child state and cancel grants after a failed resume.
    /// Titles and transcripts stay.
    pub fn invalidate_replayed_subagent_state(&mut self, cx: &mut Context<Self>) {
        for subagent in self.subagents.values() {
            subagent.update(cx, |subagent, cx| {
                if let Some(association) = subagent.subagent_association.as_mut() {
                    association.can_cancel = false;
                    cx.notify();
                }
                subagent.clear_session_state(cx).log_err();
                subagent.invalidate_replayed_subagent_state(cx);
            });
        }
    }

    pub fn parent_session_id(&self) -> Option<&acp_v2::SessionId> {
        self.parent_session_id.as_ref()
    }

    pub fn prompt_capabilities(&self) -> &acp_v2::PromptCapabilities {
        &self.prompt_capabilities
    }

    pub fn available_commands(&self) -> &[acp_v2::AvailableCommand] {
        &self.available_commands
    }

    pub fn update_available_commands(
        &mut self,
        commands: Vec<acp_v2::AvailableCommand>,
        cx: &mut Context<Self>,
    ) {
        self.available_commands = commands.clone();
        cx.emit(AcpThreadEvent::AvailableCommandsUpdated(commands));
    }

    pub fn is_draft_thread(&self) -> bool {
        self.entries().is_empty()
    }

    pub fn draft_prompt(&self) -> Option<&[acp_v2::ContentBlock]> {
        self.draft_prompt.as_deref()
    }

    pub fn draft_prompt_revision(&self) -> usize {
        self.draft_prompt_revision
    }

    pub fn set_draft_prompt(
        &mut self,
        prompt: Option<Vec<acp_v2::ContentBlock>>,
        cx: &mut Context<Self>,
    ) {
        cx.emit(AcpThreadEvent::PromptUpdated);
        self.draft_prompt = prompt;
        self.draft_prompt_revision += 1;
    }

    pub fn ui_scroll_position(&self) -> Option<gpui::ListOffset> {
        self.ui_scroll_position
    }

    pub fn set_ui_scroll_position(&mut self, position: Option<gpui::ListOffset>) {
        self.ui_scroll_position = position;
    }

    pub fn connection(&self) -> &Rc<dyn AgentConnection> {
        &self.connection
    }

    pub fn action_log(&self) -> &Entity<ActionLog> {
        &self.action_log
    }

    pub fn project(&self) -> &Entity<Project> {
        &self.project
    }

    pub fn title(&self) -> Option<SharedString> {
        self.session_info
            .title
            .clone()
            .or_else(|| self.provisional_title.clone())
    }

    pub fn has_provisional_title(&self) -> bool {
        self.provisional_title.is_some()
    }

    pub fn entries(&self) -> &[AgentThreadEntry] {
        &self.entries
    }

    pub fn apply_cursor_update(&mut self, update: acp_v2::CursorUpdate, cx: &mut Context<Self>) {
        if let Some(index) = self.cursors.apply(update, &self.entries)
            && matches!(
                self.entries.get(index),
                Some(AgentThreadEntry::UserMessage(_))
            )
        {
            cx.emit(AcpThreadEvent::EntryUpdated(index));
        }
    }

    /// The cursor to send with `session/fork` to fork at the end of this thread, if the
    /// agent announced one.
    pub fn fork_cursor_at_end(&self) -> Option<acp_v2::CursorId> {
        self.cursors.fork_cursor_at_end(&self.entries)
    }

    pub fn notices(&self) -> &[(usize, acp_v2::Notice)] {
        &self.notices
    }

    pub fn push_notice(&mut self, notice: acp_v2::Notice, cx: &mut Context<Self>) {
        let notice_id = self.next_notice_id;
        self.next_notice_id += 1;
        self.notices.push((notice_id, notice));
        cx.emit(AcpThreadEvent::NoticesUpdated);
        cx.notify();
    }

    pub fn dismiss_notice(&mut self, notice_id: usize, cx: &mut Context<Self>) {
        let previous_count = self.notices.len();
        self.notices.retain(|(id, _)| *id != notice_id);
        if self.notices.len() != previous_count {
            cx.emit(AcpThreadEvent::NoticesUpdated);
            cx.notify();
        }
    }

    /// Form elicitations stop rendering after accept, so the associated tool
    /// call is the scroll target for the user's answer.
    pub fn is_user_authored_scroll_target(&self, entry: &AgentThreadEntry) -> bool {
        match entry {
            AgentThreadEntry::UserMessage(_) => true,
            AgentThreadEntry::ToolCall(call) => self.tool_call_has_accepted_user_answer(&call.id),
            _ => false,
        }
    }

    fn tool_call_has_accepted_user_answer(&self, tool_call_id: &acp_v2::ToolCallId) -> bool {
        self.elicitations.elicitations().iter().any(|elicitation| {
            matches!(elicitation.status, ElicitationStatus::Accepted)
                // Accepting a URL elicitation only consents to opening a link,
                // so it isn't an answer.
                && matches!(elicitation.request.mode, acp_v2::ElicitationMode::Form(_))
                && matches!(
                    elicitation.request.scope(),
                    acp_v2::ElicitationScope::Session(scope)
                        if scope.tool_call_id.as_ref() == Some(tool_call_id)
                )
        })
    }

    pub fn is_compacting(&self) -> bool {
        self.entries.iter().rev().any(|entry| {
            matches!(
                entry,
                AgentThreadEntry::ContextCompaction(compaction) if compaction.is_in_progress()
            )
        })
    }

    pub fn invalidate_mermaid_caches(&self, cx: &mut App) {
        for entry in &self.entries {
            let chunks = match entry {
                AgentThreadEntry::AssistantMessage(message) => &message.chunks,
                _ => continue,
            };
            for chunk in chunks {
                let block = match chunk {
                    AssistantMessageChunk::Message { block, .. } => block,
                    AssistantMessageChunk::Thought { block, .. } => block,
                };
                for markdown in block.markdowns() {
                    markdown.update(cx, |markdown, cx| {
                        markdown.invalidate_mermaid_cache(cx);
                    });
                }
            }
        }
    }

    pub fn session_id(&self) -> &acp_v2::SessionId {
        &self.session_info.session_id
    }

    pub fn session_info(&self) -> &AgentSessionInfo {
        &self.session_info
    }

    pub fn supports_truncate(&self, cx: &App) -> bool {
        self.connection.truncate(self.session_id(), cx).is_some()
    }

    /// Whether a native session can truncate at a client-assigned message ID.
    pub fn can_rewind_to(&self, client_id: Option<&ClientUserMessageId>, cx: &App) -> bool {
        client_id.is_some() && self.parent_session_id.is_none() && self.supports_truncate(cx)
    }

    pub fn edit_target(&self, index: usize, cx: &App) -> Option<RewindTarget> {
        let message = self.entries.get(index)?.user_message()?;
        if !message.can_edit_content() {
            return None;
        }
        if self.can_rewind_to(message.client_id.as_ref(), cx) {
            return message.client_id.clone().map(RewindTarget::Native);
        }
        if self.parent_session_id.is_some()
            || self.connection.protocol_version() != Some(ProtocolVersion::V2)
            || !cx.has_flag::<AcpBetaFeatureFlag>()
        {
            return None;
        }
        self.cursors
            .rewind_cursor_before(index, &self.entries)
            .map(RewindTarget::Cursor)
    }

    pub fn work_dirs(&self) -> Option<&PathList> {
        self.session_info.work_dirs.as_ref()
    }

    pub fn set_work_dirs(&mut self, work_dirs: PathList, cx: &mut Context<Self>) {
        self.session_info.work_dirs = Some(work_dirs.clone());
        cx.emit(AcpThreadEvent::WorkingDirectoriesUpdated);
        for subagent in self.subagents.values() {
            subagent.update(cx, |subagent, cx| {
                subagent.inherit_subagent_work_dirs(Some(&work_dirs), cx)
            });
        }
    }

    /// Updates an ACP subagent's working directories from what its parent reported,
    /// inheriting each unreported field from the parent's working directories.
    pub fn inherit_subagent_work_dirs(
        &mut self,
        parent_work_dirs: Option<&PathList>,
        cx: &mut Context<Self>,
    ) {
        if !matches!(
            self.submissions.transport(),
            SubmissionTransport::AgentOwned
        ) {
            return;
        }
        let Some(work_dirs) = self
            .subagent_association
            .as_ref()
            .and_then(|association| association.effective_work_dirs(parent_work_dirs))
        else {
            return;
        };
        // `PathList` equality ignores order, but the first path is the cwd.
        if self
            .work_dirs()
            .is_some_and(|current| current.ordered_paths().eq(work_dirs.ordered_paths()))
        {
            return;
        }
        self.set_work_dirs(work_dirs, cx);
    }

    pub fn to_markdown(&self, cx: &App) -> String {
        self.entries
            .iter()
            .map(|entry| match entry {
                AgentThreadEntry::Elicitation(elicitation_id) => self
                    .elicitations
                    .elicitation(elicitation_id)
                    .map(|(_, elicitation)| {
                        format!("## Input Requested\n\n{}\n\n", elicitation.request.message)
                    })
                    .unwrap_or_else(|| entry.to_markdown(cx)),
                _ => entry.to_markdown(cx),
            })
            .collect()
    }

    pub fn emit_load_error(&mut self, error: LoadError, cx: &mut Context<Self>) {
        cx.emit(AcpThreadEvent::LoadError(error));
    }
}
