use super::{
    ConversationView, RootThreadUpdated, ServerState, ThreadError, affects_thread_metadata,
    native_available_skills, placeholder_text,
};
use crate::DEFAULT_THREAD_TITLE;
use acp_thread::{
    AcpThread, AcpThreadEvent, ForegroundActivity, LoadError, MaxOutputTokensError, ThreadStatus,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::anyhow;
use gpui::{Entity, Focusable, Window};
use ui::prelude::*;

impl ConversationView {
    pub(super) fn handle_thread_event(
        &mut self,
        thread: &Entity<AcpThread>,
        event: &AcpThreadEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let session_id = thread.read(cx).session_id().clone();
        let is_current_owner = self.as_connected().is_some_and(|connected| {
            connected
                .threads
                .get(&session_id)
                .is_some_and(|view| view.read(cx).thread == *thread)
        });
        if !is_current_owner {
            return;
        };
        let is_subagent = thread.read(cx).parent_session_id().is_some();
        if !is_subagent && affects_thread_metadata(event) {
            cx.emit(RootThreadUpdated);
        }
        match event {
            AcpThreadEvent::ActivityConfirmedIdle => {
                if !is_subagent {
                    self.send_queued_after_confirmed_idle(window, cx);
                }
            }
            AcpThreadEvent::StatusChanged => {
                if let Some(active) = self.thread_view(&session_id) {
                    active.update(cx, |active, cx| {
                        active.sync_reported_activity(cx);
                        active.sync_generating_indicator(cx);
                    });
                }
                self.dismiss_notification_if_resumed(false, cx);
            }
            AcpThreadEvent::SubmissionUpdated(submission_id) => {
                if let Some(active) = self.thread_view(&session_id) {
                    let is_latest = thread.read(cx).latest_submission_id() == Some(*submission_id);
                    active.update(cx, |active, cx| {
                        if is_latest {
                            active.current_submission = Some(*submission_id);
                        }
                        active.sync_submission_reveal(*submission_id, cx);
                        cx.notify();
                    });
                }
            }
            AcpThreadEvent::NewEntry => {
                let len = thread.read(cx).entries().len();
                let index = len - 1;
                if let Some(active) = self.thread_view(&session_id) {
                    let entry_view_state = active.read(cx).entry_view_state.clone();
                    let list_state = active.read(cx).list_state.clone();
                    entry_view_state.update(cx, |view_state, cx| {
                        view_state.sync_entry(index, thread, window, cx);
                        list_state.splice_focusable(
                            index..index,
                            [view_state
                                .entry(index)
                                .and_then(|entry| entry.focus_handle(cx))],
                        );
                    });
                    active.update(cx, |active, cx| {
                        active.sync_elicitation_state_for_entry(index, window, cx);
                        active.sync_editor_mode(cx);
                        active.sync_generating_indicator(cx);
                    });
                }
            }
            AcpThreadEvent::EntryUpdated(index) => {
                if let Some(active) = self.thread_view(&session_id) {
                    let entry_view_state = active.read(cx).entry_view_state.clone();
                    let list_state = active.read(cx).list_state.clone();
                    entry_view_state.update(cx, |view_state, cx| {
                        view_state.sync_entry(*index, thread, window, cx);
                    });
                    list_state.remeasure_items(*index..*index + 1);
                    active.update(cx, |active, cx| {
                        if active.editing_message == Some(*index)
                            && thread.read(cx).edit_target(*index, cx).is_none()
                        {
                            active.editing_message = None;
                            cx.notify();
                        }
                        active.sync_elicitation_state_for_entry(*index, window, cx);
                        active.auto_expand_streaming_thought(cx);
                        active.sync_generating_indicator(cx);
                    });
                }
            }
            AcpThreadEvent::EntriesRemoved(range) => {
                if let Some(active) = self.thread_view(&session_id) {
                    let entry_view_state = active.read(cx).entry_view_state.clone();
                    let list_state = active.read(cx).list_state.clone();
                    entry_view_state.update(cx, |view_state, _cx| view_state.remove(range.clone()));
                    list_state.splice(range.clone(), 0);
                    active.update(cx, |active, cx| {
                        active.editing_message = active
                            .editing_message
                            .filter(|index| !range.contains(index));
                        active.sync_editor_mode(cx);
                        cx.notify();
                    });
                }
            }
            AcpThreadEvent::SubagentSpawned(subagent_session_id) => {
                if let Some(subagent) = thread.read(cx).subagent(subagent_session_id).cloned() {
                    self.add_subagent_thread_view(subagent, window, cx);
                }
            }
            // The parent's card and permission rows read the association; the notify below
            // redraws them.
            AcpThreadEvent::SubagentAssociationUpdated => {}
            AcpThreadEvent::ToolAuthorizationRequested(_) => {
                self.notify_for_action("Waiting for tool confirmation", window, cx);
            }
            AcpThreadEvent::ToolAuthorizationReceived(_) => {
                self.dismiss_notification_if_resumed(true, cx);
            }
            AcpThreadEvent::ElicitationRequested(_) => {
                self.notify_for_action("Waiting for input", window, cx);
            }
            AcpThreadEvent::ElicitationResponded(_) => {
                self.dismiss_notification_if_resumed(true, cx);
            }
            AcpThreadEvent::Retry(retry) => {
                if let Some(active) = self.thread_view(&session_id) {
                    active.update(cx, |active, _cx| {
                        active.thread_retry_status = Some(retry.clone());
                    });
                }
            }
            AcpThreadEvent::Stopped {
                activity_generation,
                activity_duration,
                stop_reason,
            } => {
                if thread.read(cx).uses_reported_activity()
                    && let Some(active) = self.thread_view(&session_id)
                {
                    active
                        .read(cx)
                        .report_activity_completion(stop_reason, *activity_duration, cx);
                }
                if thread.read(cx).activity_generation() != *activity_generation
                    || thread.read(cx).foreground_activity() != ForegroundActivity::Idle
                {
                    return;
                }
                if !is_subagent {
                    self.dismiss_notification_if_resumed(true, cx);
                }
                if let Some(active) = self.thread_view(&session_id) {
                    let is_generating =
                        matches!(thread.read(cx).status(), ThreadStatus::Generating);
                    active.update(cx, |active, cx| {
                        if !is_generating {
                            if thread.read(cx).uses_reported_activity() {
                                active.sync_follow_agent_state(cx);
                            }
                            active.thread_retry_status.take();
                            active.clear_auto_expand_tracking(cx);
                            if active.list_state.is_following_tail() {
                                active.list_state.scroll_to_end();
                            }
                        }
                        active.sync_generating_indicator(cx);
                    });
                }
                if is_subagent && *stop_reason == Some(acp_v2::StopReason::EndTurn) {
                    thread.update(cx, |thread, cx| {
                        thread.mark_as_subagent_output(cx);
                    });
                }

                if *stop_reason == Some(acp_v2::StopReason::MaxTokens)
                    && thread.read(cx).uses_reported_activity()
                {
                    if let Some(active) = self.thread_view(&session_id) {
                        active.update(cx, |active, cx| {
                            active.message_queue.pause();
                            active
                                .handle_thread_error(anyhow::Error::new(MaxOutputTokensError), cx);
                        });
                    }
                    if !is_subagent {
                        self.notify_with_sound(
                            "Agent stopped at the output token limit",
                            window,
                            cx,
                        );
                    }
                    return;
                }
                if *stop_reason == Some(acp_v2::StopReason::Refusal)
                    && thread.read(cx).uses_reported_activity()
                {
                    if let Some(active) = self.thread_view(&session_id) {
                        active.update(cx, |active, cx| {
                            active.message_queue.pause();
                            active.handle_thread_error(ThreadError::Refusal, cx);
                        });
                    }
                    if !is_subagent {
                        self.notify_with_sound(
                            "Agent refused to respond to this request",
                            window,
                            cx,
                        );
                    }
                    return;
                }
                if let Some(acp_v2::StopReason::Error(details)) = stop_reason
                    && thread.read(cx).uses_reported_activity()
                {
                    if let Some(active) = self.thread_view(&session_id) {
                        let error = thread
                            .read(cx)
                            .local_execution_error()
                            .map(|error| ThreadError::from(error.as_ref()))
                            .unwrap_or_else(|| {
                                let error = details
                                    .error
                                    .as_deref()
                                    .map(|error| anyhow::Error::new(error.clone()))
                                    .unwrap_or_else(|| {
                                        anyhow!("Agent stopped because of an error")
                                    });
                                ThreadError::from(error)
                            });
                        active.update(cx, |active, cx| {
                            active.message_queue.pause();
                            active.handle_thread_error(error, cx);
                        });
                    }
                    if !is_subagent {
                        self.notify_with_sound("Agent stopped because of an error", window, cx);
                    }
                    return;
                }
                if is_subagent {
                    return;
                }

                let sent_queued_message = self.send_queued_after_confirmed_idle(window, cx);

                // Skip notifying when a queued message was just auto-sent: the agent
                // is not actually idle and a notification here would fire just before the
                // next turn starts.
                if !sent_queued_message {
                    let used_tools = thread.read(cx).used_tools_since_last_user_message();
                    self.notify_with_sound(
                        if used_tools {
                            "Finished running tools"
                        } else {
                            "New message"
                        },
                        window,
                        cx,
                    );
                }
            }
            AcpThreadEvent::Refusal => {
                let error = ThreadError::Refusal;
                if let Some(active) = self.thread_view(&session_id) {
                    active.update(cx, |active, cx| {
                        active.handle_thread_error(error, cx);
                        active.thread_retry_status.take();
                    });
                }
                if !is_subagent {
                    let model_or_agent_name = self.current_model_name(cx);
                    let notification_message =
                        format!("{} refused to respond to this request", model_or_agent_name);
                    self.notify_with_sound(&notification_message, window, cx);
                }
            }
            AcpThreadEvent::Error => {
                if let Some(active) = self.thread_view(&session_id) {
                    let is_generating =
                        matches!(thread.read(cx).status(), ThreadStatus::Generating);
                    active.update(cx, |active, cx| {
                        if !is_generating {
                            active.thread_retry_status.take();
                            if active.list_state.is_following_tail() {
                                active.list_state.scroll_to_end();
                            }
                        }
                        active.sync_generating_indicator(cx);
                    });
                }
                if !is_subagent {
                    self.notify_with_sound("Agent stopped due to an error", window, cx);
                }
            }
            AcpThreadEvent::ConnectionLost => {
                self.handle_load_error(
                    LoadError::Other(
                        "Agent connection lost. Reconnect to restore the conversation.".into(),
                    ),
                    window,
                    cx,
                );
            }
            AcpThreadEvent::LoadError(error) => {
                thread.update(cx, |thread, cx| thread.handle_connection_lost(cx));
                if let Some(view) = self.root_thread_view() {
                    if view
                        .read(cx)
                        .message_editor
                        .focus_handle(cx)
                        .is_focused(window)
                    {
                        self.focus_handle.focus(window, cx)
                    }
                }
                self.set_server_state(
                    ServerState::LoadError {
                        error: error.clone(),
                    },
                    cx,
                );
            }
            AcpThreadEvent::TitleUpdated => {
                let title = self
                    .title_override(cx)
                    .or_else(|| thread.read(cx).title())
                    .unwrap_or_else(|| DEFAULT_THREAD_TITLE.into());
                if let Some(active_thread) = self.thread_view(&session_id) {
                    active_thread.update(cx, |active_thread, cx| {
                        active_thread.sync_title_editor(title, window, cx);
                    });
                }
                cx.notify();
            }
            AcpThreadEvent::PromptCapabilitiesUpdated => {
                if let Some(active) = self.thread_view(&session_id) {
                    active.update(cx, |active, _cx| {
                        active.session_capabilities.write().set_prompt_capabilities(
                            thread.read(_cx).prompt_capabilities().clone(),
                        );
                    });
                }
            }
            AcpThreadEvent::TokenUsageUpdated(update) => {
                if let Some(active) = self.thread_view(&session_id) {
                    active.update(cx, |active, cx| {
                        active.update_turn_tokens(*update, cx);
                    });
                }
            }
            AcpThreadEvent::AvailableCommandsUpdated(available_commands) => {
                if let Some(thread_view) = self.thread_view(&session_id) {
                    let available_skills = thread
                        .read(cx)
                        .connection()
                        .clone()
                        .downcast::<agent::NativeAgentConnection>()
                        .map(|native_connection| {
                            native_available_skills(&native_connection, &session_id, cx)
                        })
                        .unwrap_or_default();

                    let agent_display_name =
                        self.agent_display_name(thread.read(cx).connection().as_ref(), cx);

                    thread_view.update(cx, |thread_view, cx| {
                        let has_slash_completions = {
                            let mut session_capabilities = thread_view.session_capabilities.write();
                            session_capabilities.set_available_commands(available_commands.clone());
                            session_capabilities.set_available_skills(available_skills);
                            session_capabilities.has_slash_completions()
                        };
                        let new_placeholder =
                            placeholder_text(agent_display_name.as_ref(), has_slash_completions);
                        thread_view.message_editor.update(cx, |editor, cx| {
                            editor.set_placeholder_text(&new_placeholder, window, cx);
                        });
                    });
                }
            }
            AcpThreadEvent::ModeUpdated(_mode) => {
                // The connection keeps track of the mode
                cx.notify();
            }
            AcpThreadEvent::ConfigOptionsUpdated(_) => {
                // The watch task in ConfigOptionsView handles rebuilding selectors
                cx.notify();
            }
            AcpThreadEvent::WorkingDirectoriesUpdated => {
                cx.notify();
            }
            AcpThreadEvent::NoticesUpdated => {
                if let Some(thread_view) = self.thread_view(&session_id) {
                    thread_view.update(cx, |_, cx| cx.notify());
                }
            }
            AcpThreadEvent::PromptUpdated => {
                if !is_subagent && thread.read(cx).is_draft_thread() {
                    self.schedule_draft_prompt_persist(cx);
                }
                cx.notify();
            }
        }
        cx.notify();
    }
}
