use super::{
    AuthState, ConnectedServerState, Conversation, ConversationView, LoadingView, ServerState,
};
use crate::agent_connection_store::{
    AgentConnectedState, AgentConnectionEntry, AgentConnectionEntryEvent, AgentConnectionStore,
};
use crate::{Agent, AgentInitialContent, AgentThreadSource};
use acp_thread::{AgentConnection, AuthRequired, ExistingSession, LoadError};
use agent::NativeAgentServer;
use agent_client_protocol::v2::schema as acp_v2;
use agent_servers::AgentServer;
use anyhow::{Context as _, Result, anyhow};
use collections::HashMap;
use futures::FutureExt as _;
use gpui::{Entity, Focusable, SharedString, Task, WeakEntity, Window};
use project::Project;
use std::rc::Rc;
use std::time::Duration;
use ui::prelude::*;
use util::ResultExt;
use workspace::PathList;

impl ConversationView {
    pub(super) fn initial_state(
        agent: Rc<dyn AgentServer>,
        connection_store: Entity<AgentConnectionStore>,
        connection_key: Agent,
        existing_session: Option<ExistingSession>,
        work_dirs: Option<PathList>,
        title: Option<SharedString>,
        project: Entity<Project>,
        initial_content: Option<AgentInitialContent>,
        source: AgentThreadSource,
        preflight_new_session: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> ServerState {
        if project.read(cx).is_via_collab()
            && agent.clone().downcast::<NativeAgentServer>().is_none()
        {
            return ServerState::LoadError {
                error: LoadError::Other(
                    "External agents are not yet supported in shared projects.".into(),
                ),
            };
        }
        let work_dirs = work_dirs.unwrap_or_else(|| project.read(cx).default_path_list(cx));

        let (connection_entry, connect_result) =
            if let Some(ExistingSession::Active(thread)) = &existing_session {
                // The store may have replaced the connection while the fork was in flight.
                let connection = thread.read(cx).connection().clone();
                let entry = connection_store
                    .read(cx)
                    .entry(&connection_key)
                    .filter(|entry| {
                        matches!(entry.read(cx), AgentConnectionEntry::Connected(state)
                            if Rc::ptr_eq(&state.connection, &connection))
                    })
                    .cloned();
                (
                    entry,
                    Task::ready(Ok(AgentConnectedState { connection })).shared(),
                )
            } else {
                let entry = connection_store.update(cx, |store, cx| {
                    store.request_connection(connection_key, agent, cx)
                });
                let result = entry.read(cx).wait_for_connection();
                (Some(entry), result)
            };

        let connection_entry_subscription = connection_entry.map(|connection_entry| {
            cx.subscribe(&connection_entry, |this, _entry, event, cx| match event {
                AgentConnectionEntryEvent::NewVersionAvailable(version) => {
                    if let Some(thread) = this.root_thread_view() {
                        thread.update(cx, |thread, cx| {
                            thread.new_server_version_available = Some(version.clone());
                            cx.notify();
                        });
                    }
                }
                AgentConnectionEntryEvent::LoadingStatusChanged(status) => {
                    this.loading_status = status.clone();
                    cx.notify();
                }
            })
        });

        let side = crate::agent_sidebar_side(cx);
        let thread_location = "current_worktree";

        let load_task = cx.spawn_in(window, async move |this, cx| {
            let connection = match connect_result.await {
                Ok(AgentConnectedState { connection, .. }) => connection,
                Err(err) => {
                    this.update_in(cx, |this, window, cx| {
                        this.handle_load_error(err, window, cx);
                        cx.notify();
                    })
                    .log_err();
                    return;
                }
            };

            this.update_in(cx, |this, _window, cx| {
                let request_elicitation_subscription =
                    Self::request_elicitation_subscription(&connection, cx);
                if let ServerState::Loading {
                    connection: loading_connection,
                    _request_elicitation_subscription,
                    ..
                } = &mut this.server_state
                {
                    *loading_connection = Some(connection.clone());
                    *_request_elicitation_subscription = request_elicitation_subscription;
                    cx.notify();
                }
            })
            .log_err();

            telemetry::event!(
                "Agent Thread Started",
                agent = connection.telemetry_id(),
                source = source.as_str(),
                side = side,
                thread_location = thread_location
            );

            if preflight_new_session
                && existing_session.is_none()
                && Self::preflight_auth(&this, &connection, cx).await.is_err()
            {
                // The view or its pending startup was replaced.
                return;
            }

            let mut history_unavailable = false;
            let Some(task) = this
                .update_in(cx, |this, _window, cx| {
                    let connection = connection.clone();
                    match existing_session {
                        None => connection.new_session(project, work_dirs, cx),
                        Some(ExistingSession::Active(thread)) => {
                            history_unavailable = true;
                            Task::ready(Ok(thread))
                        }
                        Some(ExistingSession::ById(id)) if connection.supports_load_session() => {
                            connection.load_session(id, project, work_dirs, title, cx)
                        }
                        Some(ExistingSession::ById(_)) if this.recovery.is_some() => {
                            Task::ready(Err(anyhow!(
                                "Reconnecting requires full history replay. Saved input has been kept."
                            )))
                        }
                        Some(ExistingSession::ById(id)) => {
                            history_unavailable = true;
                            connection.resume_session(id, project, work_dirs, title, cx)
                        }
                    }
                })
                .log_err()
            else {
                return;
            };

            let result = task.await;
            if let Err(error) = &result
                && let Some(auth_required) = AuthRequired::from_error(error)
            {
                cx.update(|window, cx| {
                    Self::handle_auth_required(this, auth_required, connection, None, window, cx)
                })
                .log_err();
                return;
            }

            this.update_in(cx, |this, window, cx| {
                match result {
                    Ok(thread) => {
                        if let Some(recovery) = &this.recovery {
                            thread.update(cx, |thread, cx| {
                                thread.set_draft_prompt(Some(recovery.draft.clone()), cx);
                            });
                        }
                        this.clear_resolved_request_elicitations_for_connection(&connection, cx);
                        let root_session_id = thread.read(cx).session_id().clone();

                        let conversation = cx.new(|cx| {
                            let mut conversation = Conversation::default();
                            conversation.register_thread(thread.clone(), cx);
                            conversation
                        });

                        let current = this.new_thread_view(
                            thread,
                            conversation.clone(),
                            history_unavailable,
                            initial_content,
                            window,
                            cx,
                        );

                        if let Some(recovery) = &this.recovery {
                            current.update(cx, |view, cx| {
                                view.restore_recovery(recovery, window, cx);
                            });
                        }

                        if this.has_pending_selections() {
                            current.update(cx, |thread, cx| {
                                thread.message_editor.update(cx, |editor, cx| {
                                    for selection in std::mem::take(&mut this.pending_selections) {
                                        editor.insert_selections(selection, window, cx);
                                    }
                                });
                            });
                        }

                        if this.focus_handle.contains_focused(window, cx) {
                            current
                                .read(cx)
                                .message_editor
                                .focus_handle(cx)
                                .focus(window, cx);
                        }

                        this.root_session_id = Some(root_session_id.clone());
                        let request_elicitation_subscription =
                            Self::request_elicitation_subscription(&connection, cx);
                        this.set_server_state(
                            ServerState::Connected(ConnectedServerState {
                                connection,
                                auth_state: AuthState::Ok,
                                deferred_start: None,
                                active_id: Some(root_session_id.clone()),
                                threads: HashMap::from_iter([(root_session_id, current)]),
                                conversation,
                                _connection_entry_subscription: connection_entry_subscription,
                                _request_elicitation_subscription: request_elicitation_subscription,
                            }),
                            cx,
                        );
                        if let Some(recovery) = this.recovery.take() {
                            this.saved_submissions.extend(recovery.submissions);
                        }
                    }
                    Err(err) => {
                        this.handle_load_error(
                            LoadError::Other(err.to_string().into()),
                            window,
                            cx,
                        );
                    }
                };
            })
            .log_err();
        });

        let loading_view = cx.new(|_cx| LoadingView {
            _load_task: load_task,
        });

        ServerState::Loading {
            _loading: loading_view,
            connection: None,
            _request_elicitation_subscription: None,
        }
    }

    async fn preflight_auth(
        this: &WeakEntity<Self>,
        connection: &Rc<dyn AgentConnection>,
        cx: &mut gpui::AsyncWindowContext,
    ) -> Result<()> {
        use gpui::FutureExt as _;

        let Some(mut status) = connection.auth_status() else {
            return Ok(());
        };
        if !connection
            .auth_methods()
            .iter()
            .any(acp_thread::auth_methods::is_supported)
        {
            return Ok(());
        }
        // The query is shared by all views. A slow agent must not hold up session/new.
        if status.borrow().is_none()
            && !matches!(
                status
                    .changed()
                    .with_timeout(Duration::from_millis(200), cx.background_executor())
                    .await,
                Ok(Ok(()))
            )
        {
            return Ok(());
        }
        if !status
            .borrow()
            .as_ref()
            .is_some_and(|s| s.state == acp_v2::AuthState::Unauthenticated)
        {
            return Ok(());
        }

        let (signed_in, wait) = futures::channel::oneshot::channel();
        cx.update(|window, cx| {
            Self::handle_auth_required(
                this.clone(),
                AuthRequired::new(),
                connection.clone(),
                Some(signed_in),
                window,
                cx,
            )
        })?;
        let mut wait = wait.fuse();
        loop {
            futures::select_biased! {
                result = wait => { result?; break; },
                update = status.recv().fuse() => {
                    if !update?.is_some_and(|snapshot| snapshot.state == acp_v2::AuthState::Unauthenticated)
                        && this.read_with(cx, |view, _| view.auth_task.is_none())? {
                        break;
                    }
                }
            }
        }

        this.update(cx, |view, cx| -> Result<()> {
            let deferred = view
                .as_connected_mut()
                .and_then(|s| s.deferred_start.take())
                .context("Session startup was replaced")?;
            let subscription = Self::request_elicitation_subscription(connection, cx);
            view.set_server_state(
                ServerState::Loading {
                    _loading: deferred.loading,
                    connection: Some(connection.clone()),
                    _request_elicitation_subscription: subscription,
                },
                cx,
            );
            Ok(())
        })?
    }
}
