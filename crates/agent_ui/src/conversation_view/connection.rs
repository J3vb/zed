use super::{
    AcpServerViewEvent, AgentCodeSpanResolver, ConversationView, RootThreadUpdated, ServerState,
    StateChange,
};
use crate::agent_connection_store::{AgentConnectionEntry, AgentConnectionStore};
use crate::thread_metadata_store::{ThreadId, ThreadMetadataStore};
use crate::{Agent, AgentInitialContent, AgentThreadSource};
use acp_thread::{AgentConnection, ElicitationStore, ExistingSession};
use agent::ThreadStore;
use agent_servers::AgentServer;
use collections::HashMap;
use gpui::{Entity, SharedString, Subscription, WeakEntity, Window};
use project::Project;
use settings::SettingsStore;
use std::rc::Rc;
use theme_settings::{AgentBufferFontSize, AgentUiFontSize};
use ui::prelude::*;
use workspace::{PathList, Workspace};

impl ConversationView {
    pub fn new(
        agent: Rc<dyn AgentServer>,
        connection_store: Entity<AgentConnectionStore>,
        connection_key: Agent,
        existing_session: Option<ExistingSession>,
        thread_id: Option<ThreadId>,
        work_dirs: Option<PathList>,
        title: Option<SharedString>,
        initial_content: Option<AgentInitialContent>,
        workspace: WeakEntity<Workspace>,
        project: Entity<Project>,
        thread_store: Option<Entity<ThreadStore>>,
        source: AgentThreadSource,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let agent_server_store = project.read(cx).agent_server_store().clone();
        let code_span_resolver = AgentCodeSpanResolver::new(&project.downgrade(), cx);
        let mut subscriptions = vec![
            cx.observe_global_in::<SettingsStore>(window, Self::agent_ui_font_size_changed),
            cx.observe_global_in::<SettingsStore>(window, Self::invalidate_mermaid_caches),
            cx.observe_global_in::<AgentUiFontSize>(window, Self::agent_ui_font_size_changed),
            cx.observe_global_in::<AgentBufferFontSize>(window, Self::agent_ui_font_size_changed),
            cx.subscribe_in(
                &agent_server_store,
                window,
                Self::handle_agent_servers_updated,
            ),
        ];
        subscriptions.push(cx.subscribe(&project, {
            let resolver = code_span_resolver.clone();
            move |_this: &mut Self, _project, event: &project::Event, cx| {
                if matches!(
                    event,
                    project::Event::WorktreeAdded(_)
                        | project::Event::WorktreeRemoved(_)
                        | project::Event::WorktreeUpdatedEntries(_, _)
                ) {
                    resolver.clear_cache();
                    cx.notify();
                }
            }
        }));

        cx.on_release(|this, cx| {
            this.request_elicitation_form_states.clear();
            if let Some(connected) = this.as_connected() {
                connected.release_sessions(cx).detach_and_log_err(cx);
            }
            if let Some(tag) = this.notification_tag.take() {
                super::super::system_notifications::dismiss(cx, &tag);
            }
        })
        .detach();

        let thread_id = thread_id.unwrap_or_else(ThreadId::new);

        Self {
            agent: agent.clone(),
            connection_store: connection_store.clone(),
            connection_key: connection_key.clone(),
            agent_server_store,
            workspace,
            project: project.clone(),
            thread_store,
            thread_id,
            root_session_id: existing_session.as_ref().map(|session| match session {
                ExistingSession::ById(id) => id.clone(),
                ExistingSession::Active(thread) => thread.read(cx).session_id().clone(),
            }),
            server_state: Self::initial_state(
                agent,
                connection_store,
                connection_key,
                existing_session,
                work_dirs,
                title,
                project,
                initial_content,
                source,
                true,
                window,
                cx,
            ),
            recovery: None,
            saved_submissions: Vec::new(),
            pending_selections: Vec::new(),
            notification_tag: None,
            notification_for_action: false,
            notification_subscriptions: Vec::new(),
            auth_task: None,
            loading_status: None,
            last_theme_id: Some(cx.theme().id.clone()),
            draft_prompt_persist_task: None,
            code_span_resolver,
            request_elicitation_form_states: HashMap::default(),
            _subscriptions: subscriptions,
            focus_handle: cx.focus_handle(),
        }
    }

    pub(super) fn set_server_state(&mut self, state: ServerState, cx: &mut Context<Self>) {
        if matches!(&state, ServerState::LoadError { .. })
            && let Some(view) = self.root_thread_view()
            && let Some(recovery) = view.read(cx).snapshot_recovery(cx)
        {
            self.draft_prompt_persist_task.take();
            self.recovery = Some(recovery);
        }
        let previous_request_elicitation_connection = self.request_elicitation_connection();
        let next_request_elicitation_connection =
            Self::request_elicitation_connection_for_state(&state);

        if let Some(connected) = self.as_connected() {
            connected.release_sessions(cx).detach_and_log_err(cx);
        }

        if let Some(connection) = previous_request_elicitation_connection
            && !next_request_elicitation_connection
                .as_ref()
                .is_some_and(|next_connection| Rc::ptr_eq(&connection, next_connection))
        {
            self.request_elicitation_form_states.clear();
        }

        self.server_state = state;
        cx.emit(StateChange);
        cx.emit(AcpServerViewEvent::ActiveThreadChanged);
        if matches!(&self.server_state, ServerState::Connected(_)) {
            cx.emit(RootThreadUpdated);
        }
        cx.notify();
    }

    pub(super) fn request_elicitation_subscription(
        connection: &Rc<dyn AgentConnection>,
        cx: &mut Context<Self>,
    ) -> Option<Subscription> {
        let store = connection.request_elicitations()?;
        Some(cx.observe(&store, |this, _store, cx| {
            if let Some(active_thread) = this.active_thread().cloned() {
                active_thread.update(cx, |_thread, cx| cx.notify());
            }
            cx.notify();
        }))
    }

    pub(super) fn request_elicitation_connection(&self) -> Option<Rc<dyn AgentConnection>> {
        Self::request_elicitation_connection_for_state(&self.server_state)
    }

    pub(super) fn active_thread_renders_request_elicitations(&self) -> bool {
        match &self.server_state {
            ServerState::Connected(connected) => {
                connected.auth_state.is_ok() && connected.active_view().is_some()
            }
            _ => false,
        }
    }

    fn request_elicitation_connection_for_state(
        state: &ServerState,
    ) -> Option<Rc<dyn AgentConnection>> {
        match state {
            ServerState::Loading {
                connection: Some(connection),
                ..
            } => Some(connection.clone()),
            ServerState::Connected(connected) => Some(connected.connection.clone()),
            ServerState::Loading {
                connection: None, ..
            }
            | ServerState::LoadError { .. } => None,
        }
    }

    pub(super) fn request_elicitation_store(&self) -> Option<Entity<ElicitationStore>> {
        self.request_elicitation_connection()?
            .request_elicitations()
    }

    /// Drops the cached connection for this agent (so the next request spawns a
    /// fresh server process) and rebuilds the thread state from scratch.
    pub(crate) fn retry_connection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.connection_store.update(cx, |store, cx| {
            store.restart_connection(self.connection_key.clone(), self.agent.clone(), cx);
        });
        self.reset(window, cx);
    }

    /// Restarting the agent would leave an active session running in the old process, out of
    /// the user's reach.
    pub(super) fn retry_load(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.connection_store.read(cx).entry(&self.connection_key);
        if let Some(entry) = entry
            && let AgentConnectionEntry::Connected(state) = entry.read(cx)
            && let Some(session_id) = &self.root_session_id
            && state.connection.is_session_interrupted(session_id)
        {
            self.reset(window, cx);
        } else {
            self.retry_connection(window, cx);
        }
    }

    pub(super) fn reset(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (resume_session_id, work_dirs, title) = self
            .root_thread_view()
            .map(|thread_view| {
                let tv = thread_view.read(cx);
                let thread = tv.thread.read(cx);
                (
                    Some(thread.session_id().clone()),
                    thread.work_dirs().cloned(),
                    thread.title(),
                )
            })
            .or_else(|| {
                self.recovery.as_ref().map(|recovery| {
                    (
                        Some(recovery.session_id.clone()),
                        recovery.work_dirs.clone(),
                        recovery.title.clone(),
                    )
                })
            })
            .unwrap_or_else(|| {
                let session_id = self.root_session_id.clone();
                let (work_dirs, title) = session_id
                    .as_ref()
                    .and_then(|id| {
                        let store = ThreadMetadataStore::try_global(cx)?;
                        let entry = store.read(cx).entry_by_session(id)?;
                        Some((Some(entry.folder_paths().clone()), entry.title()))
                    })
                    .unwrap_or((None, None));
                (session_id, work_dirs, title)
            });

        self.clear_resolved_request_elicitations(cx);
        self.loading_status = None;

        let state = Self::initial_state(
            self.agent.clone(),
            self.connection_store.clone(),
            self.connection_key.clone(),
            resume_session_id.map(ExistingSession::ById),
            work_dirs,
            title,
            self.project.clone(),
            None,
            AgentThreadSource::AgentPanel,
            // Explicit retries, including after a successful login, must reach the agent
            // even if its last reported snapshot still says signed out.
            false,
            window,
            cx,
        );
        self.set_server_state(state, cx);
    }
}
