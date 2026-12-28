use super::{Conversation, ThreadView};
use acp_thread::{AgentConnection, LoadError};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use collections::HashMap;
use gpui::{App, Entity, Subscription, Task};
use markdown::Markdown;
use std::rc::Rc;
use ui::prelude::*;

pub(super) enum ServerState {
    Loading {
        _loading: Entity<LoadingView>,
        connection: Option<Rc<dyn AgentConnection>>,
        _request_elicitation_subscription: Option<Subscription>,
    },
    LoadError {
        error: LoadError,
    },
    Connected(ConnectedServerState),
}

// current -> Entity
// hashmap of threads, current becomes session_id
pub struct ConnectedServerState {
    pub(super) auth_state: AuthState,
    pub(super) deferred_start: Option<DeferredSessionStart>,
    pub(super) active_id: Option<acp_v2::SessionId>,
    pub(crate) threads: HashMap<acp_v2::SessionId, Entity<ThreadView>>,
    pub(super) connection: Rc<dyn AgentConnection>,
    pub(super) conversation: Entity<Conversation>,
    pub(super) _connection_entry_subscription: Option<Subscription>,
    pub(super) _request_elicitation_subscription: Option<Subscription>,
}

pub(super) enum AuthState {
    Ok,
    Unauthenticated {
        description: Option<Entity<Markdown>>,
        pending_auth_method: Option<acp_v2::AuthMethodId>,
    },
}

impl AuthState {
    pub fn is_ok(&self) -> bool {
        matches!(self, Self::Ok)
    }
}

pub(super) struct LoadingView {
    pub(super) _load_task: Task<()>,
}

/// Keep the original startup task (including its working directories and initial input)
/// alive while the sign-in callout occupies the panel.
pub(super) struct DeferredSessionStart {
    pub(super) loading: Entity<LoadingView>,
    pub(super) signed_in: Option<futures::channel::oneshot::Sender<()>>,
}

#[derive(Debug)]
pub(super) struct SessionCloseErrors {
    pub(super) failures: Vec<(acp_v2::SessionId, anyhow::Error)>,
}

impl std::fmt::Display for SessionCloseErrors {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "Failed to close agent sessions")?;
        for (session_id, error) in &self.failures {
            write!(formatter, "\n{session_id}: {error:#}")?;
        }
        Ok(())
    }
}

impl std::error::Error for SessionCloseErrors {}

impl ConnectedServerState {
    pub fn active_view(&self) -> Option<&Entity<ThreadView>> {
        self.active_id.as_ref().and_then(|id| self.threads.get(id))
    }

    pub fn has_thread_error(&self, cx: &App) -> bool {
        self.active_view()
            .map_or(false, |view| view.read(cx).thread_error.is_some())
    }

    pub fn navigate_to_thread(&mut self, session_id: acp_v2::SessionId) {
        if self.threads.contains_key(&session_id) {
            self.active_id = Some(session_id);
        }
    }

    pub fn close_all_sessions(&self, cx: &mut App) -> Task<Result<()>> {
        if !self.connection.supports_close_session() {
            return Task::ready(Ok(()));
        }
        // Initiate cleanup before a replacement can rebind the same session IDs.
        let tasks = self
            .threads
            .values()
            .map(|view| {
                let session_id = view.read(cx).thread.read(cx).session_id().clone();
                let closing = self.connection.clone().close_session(&session_id, cx);
                async move { (session_id, closing.await) }
            })
            .collect::<Vec<_>>();
        cx.background_spawn(async move {
            let failures = futures::future::join_all(tasks)
                .await
                .into_iter()
                .filter_map(|(session_id, result)| result.err().map(|error| (session_id, error)))
                .collect::<Vec<_>>();
            if failures.is_empty() {
                Ok(())
            } else {
                Err(SessionCloseErrors { failures }.into())
            }
        })
    }

    pub(super) fn release_sessions(&self, cx: &mut App) -> Task<Result<()>> {
        if self.connection.should_close_sessions_on_release() {
            self.close_all_sessions(cx)
        } else {
            Task::ready(Ok(()))
        }
    }
}
