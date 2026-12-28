use super::{ConversationView, subagent_sessions_referenced_by_tool_calls};
use acp_thread::AcpThread;
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{Entity, Window};
use ui::prelude::*;

impl ConversationView {
    pub(super) fn add_subagent_thread_views(
        &mut self,
        parent_session_id: &acp_v2::SessionId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(parent_thread) = self
            .thread_view(parent_session_id)
            .map(|view| view.read(cx).thread.clone())
        else {
            return;
        };
        let subagents = parent_thread
            .read(cx)
            .subagents()
            .cloned()
            .collect::<Vec<_>>();
        for subagent in subagents {
            self.add_subagent_thread_view(subagent, window, cx);
        }
        let referenced_subagent_ids =
            subagent_sessions_referenced_by_tool_calls(parent_thread.read(cx))
                .cloned()
                .collect::<Vec<_>>();
        for subagent_id in referenced_subagent_ids {
            self.load_subagent_session(subagent_id, parent_session_id.clone(), cx);
        }
    }

    pub(super) fn add_subagent_thread_view(
        &mut self,
        subagent: Entity<AcpThread>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(connected) = self.as_connected() else {
            return;
        };
        let subagent_session_id = subagent.read(cx).session_id().clone();
        if connected.threads.contains_key(&subagent_session_id) {
            return;
        }
        let conversation = connected.conversation.clone();
        conversation.update(cx, |conversation, cx| {
            conversation.register_thread(subagent.clone(), cx);
        });
        let view = self.new_thread_view(subagent, conversation, false, None, window, cx);
        if let Some(connected) = self.as_connected_mut() {
            connected.threads.insert(subagent_session_id, view);
        }
    }

    /// Restores a child session that a tool call references but its parent does not
    /// own, such as a native subagent from a thread loaded from the database. Children
    /// the parent already owns are never loaded: ACP forbids loading subagent sessions.
    /// Neither is any session where the subagents RFD applies, since a child referenced
    /// there may still be announced, and loading it first would reject the announcement.
    pub(super) fn load_subagent_session(
        &mut self,
        subagent_id: acp_v2::SessionId,
        parent_session_id: acp_v2::SessionId,
        cx: &mut Context<Self>,
    ) {
        let Some(connected) = self.as_connected() else {
            return;
        };
        if connected.threads.contains_key(&subagent_id)
            || !connected.connection.supports_load_session()
            || connected.connection.announces_subagents()
        {
            return;
        }
        let Some(parent_thread) = connected
            .threads
            .get(&parent_session_id)
            .map(|view| view.read(cx).thread.clone())
        else {
            return;
        };
        if parent_thread.read(cx).subagent(&subagent_id).is_some() {
            return;
        }
        let work_dirs = parent_thread
            .read(cx)
            .work_dirs()
            .cloned()
            .unwrap_or_else(|| self.project.read(cx).default_path_list(cx));

        let subagent_thread_task = connected.connection.clone().load_session(
            subagent_id,
            self.project.clone(),
            work_dirs,
            None,
            cx,
        );

        let parent_thread = parent_thread.downgrade();
        cx.spawn(async move |_, cx| {
            let subagent_thread = subagent_thread_task.await?;
            let registered = parent_thread.update(cx, |parent_thread, cx| {
                parent_thread.register_subagent(subagent_thread, cx);
            });
            if registered.is_err() {
                log::debug!("Subagent parent was released while its session loaded");
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }
}
