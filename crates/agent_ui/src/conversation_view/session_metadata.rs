use super::{ConversationView, ServerState, thread_view};
use crate::thread_metadata_store::{ThreadId, ThreadMetadataStore};
use crate::{Agent, DEFAULT_THREAD_TITLE};
use acp_thread::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, LoadError, PermissionOptions,
    SelectedPermissionOutcome,
};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{App, Entity, Focusable, SharedString, Window};
use std::rc::Rc;
use ui::prelude::*;

pub(super) fn permission_option_for_action(
    options: &PermissionOptions,
    kind: acp_v2::PermissionOptionKind,
) -> Option<&acp_v2::PermissionOption> {
    if kind == acp_v2::PermissionOptionKind::AllowAlways
        && let PermissionOptions::Flat(options) = options
        && let Some(option) = options.iter().find(|option| {
            option.option_id.0.as_ref() == acp_thread::SandboxPermission::AllowAlways.as_id()
        })
    {
        return Some(option);
    }

    options.first_option_of_kind(kind)
}

pub(super) fn resolve_outcome_from_selection(
    options: &PermissionOptions,
    selection: Option<&thread_view::PermissionSelection>,
    is_allow: bool,
) -> Option<SelectedPermissionOutcome> {
    let choices = match options {
        PermissionOptions::Dropdown(choices) => choices.as_slice(),
        PermissionOptions::DropdownWithPatterns { choices, .. } => choices.as_slice(),
        PermissionOptions::Flat(_) => {
            let kind = if is_allow {
                acp_v2::PermissionOptionKind::AllowOnce
            } else {
                acp_v2::PermissionOptionKind::RejectOnce
            };
            let option = options.first_option_of_kind(kind)?;
            return Some(SelectedPermissionOutcome::new(
                option.option_id.clone(),
                option.kind.clone(),
            ));
        }
    };

    // When in per-command pattern mode, use the checked patterns.
    if let Some(thread_view::PermissionSelection::SelectedPatterns(checked)) = selection {
        if let Some(outcome) = options.build_outcome_for_checked_patterns(checked, is_allow) {
            return Some(outcome);
        }
    }

    // Use the selected granularity choice ("Always for terminal" or "Only this time").
    let selected_index = selection
        .and_then(|s| s.choice_index())
        .unwrap_or_else(|| choices.len().saturating_sub(1));
    let selected_choice = choices.get(selected_index).or(choices.last())?;
    Some(selected_choice.build_outcome(is_allow))
}

pub(super) fn subagent_sessions_referenced_by_tool_calls(
    thread: &AcpThread,
) -> impl Iterator<Item = &acp_v2::SessionId> {
    thread.entries().iter().filter_map(|entry| match entry {
        AgentThreadEntry::ToolCall(call) => call
            .subagent_session_info
            .as_ref()
            .map(|info| &info.session_id),
        _ => None,
    })
}

pub(super) fn affects_thread_metadata(event: &AcpThreadEvent) -> bool {
    match event {
        AcpThreadEvent::NewEntry
        | AcpThreadEvent::TitleUpdated
        | AcpThreadEvent::ToolAuthorizationRequested(_)
        | AcpThreadEvent::ToolAuthorizationReceived(_)
        | AcpThreadEvent::ElicitationRequested(_)
        | AcpThreadEvent::ElicitationResponded(_)
        | AcpThreadEvent::Stopped { .. }
        | AcpThreadEvent::Error
        | AcpThreadEvent::ConnectionLost
        | AcpThreadEvent::LoadError(_)
        | AcpThreadEvent::Refusal
        | AcpThreadEvent::WorkingDirectoriesUpdated => true,
        // --
        AcpThreadEvent::EntryUpdated(_)
        | AcpThreadEvent::ActivityConfirmedIdle
        | AcpThreadEvent::StatusChanged
        | AcpThreadEvent::SubmissionUpdated(_)
        | AcpThreadEvent::EntriesRemoved(_)
        | AcpThreadEvent::Retry(_)
        | AcpThreadEvent::TokenUsageUpdated(_)
        | AcpThreadEvent::PromptCapabilitiesUpdated
        | AcpThreadEvent::AvailableCommandsUpdated(_)
        | AcpThreadEvent::ModeUpdated(_)
        | AcpThreadEvent::ConfigOptionsUpdated(_)
        | AcpThreadEvent::SubagentSpawned(_)
        | AcpThreadEvent::SubagentAssociationUpdated
        | AcpThreadEvent::NoticesUpdated
        | AcpThreadEvent::PromptUpdated => false,
    }
}

impl ConversationView {
    pub fn agent_key(&self) -> &Agent {
        &self.connection_key
    }

    /// User renames are stored in ThreadMetadataStore.
    /// Some agents can't set titles directly, so this should be checked
    /// when rendering the thread's title.
    pub(super) fn title_override(&self, cx: &App) -> Option<SharedString> {
        ThreadMetadataStore::try_global(cx).and_then(|store| {
            store
                .read(cx)
                .entry(self.thread_id)
                .and_then(|metadata| metadata.title_override.clone())
        })
    }

    pub fn title(&self, cx: &App) -> SharedString {
        match &self.server_state {
            ServerState::Connected(view) => view
                .active_view()
                .and_then(|v| v.read(cx).thread.read(cx).title())
                .unwrap_or_else(|| DEFAULT_THREAD_TITLE.into()),
            ServerState::Loading { .. } => self
                .loading_status
                .clone()
                .unwrap_or_else(|| "Loading…".into()),
            ServerState::LoadError { error, .. } => match error {
                LoadError::Unsupported { .. } => {
                    format!("Upgrade {}", self.agent.agent_id()).into()
                }
                LoadError::FailedToInstall(_) => {
                    format!("Failed to Install {}", self.agent.agent_id()).into()
                }
                LoadError::Exited { .. } => format!("{} Exited", self.agent.agent_id()).into(),
                LoadError::Other(_) => format!("Error Loading {}", self.agent.agent_id()).into(),
            },
        }
    }

    pub fn cancel_generation(&mut self, cx: &mut Context<Self>) {
        if let Some(active) = self.active_thread() {
            active.update(cx, |active, cx| {
                active.cancel_generation(cx);
            });
        }
    }

    pub fn parent_id(&self) -> ThreadId {
        self.thread_id
    }

    pub fn is_loading(&self) -> bool {
        matches!(self.server_state, ServerState::Loading { .. })
    }

    pub(super) fn send_queued_after_confirmed_idle(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        self.root_thread_view().is_some_and(|active| {
            active.update(cx, |active, cx| {
                let is_first_editor_focused = active
                    .message_queue
                    .first()
                    .is_some_and(|entry| entry.editor.focus_handle(cx).is_focused(window));
                active.send_queued_message_after_generation_stopped(
                    is_first_editor_focused,
                    window,
                    cx,
                )
            })
        })
    }

    pub(crate) fn as_native_connection(
        &self,
        cx: &App,
    ) -> Option<Rc<agent::NativeAgentConnection>> {
        self.root_thread(cx)?
            .read(cx)
            .connection()
            .clone()
            .downcast()
    }

    pub fn as_native_thread(&self, cx: &App) -> Option<Entity<agent::Thread>> {
        self.as_native_connection(cx)?
            .thread(self.root_session_id.as_ref()?, cx)
    }
}
