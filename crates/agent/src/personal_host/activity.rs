use super::{HostStatus, PersonalHost, ThreadStatus, acp};
use anyhow::{Result, anyhow};
use gpui::{App, Context, Task};
use language_model::LanguageModelProviderId;
use std::sync::Arc;
use uuid::Uuid;

pub struct ActiveTurn {
    pub id: Uuid,
    pub thread_id: String,
    pub title: String,
    pub status: HostStatus,
}

impl PersonalHost {
    pub fn uses_provider(
        &self,
        thread_id: &str,
        provider: &LanguageModelProviderId,
        cx: &App,
    ) -> bool {
        let session = acp::SessionId::new(Arc::<str>::from(thread_id));
        let Some(session) = self.agent.read(cx).sessions.get(&session) else {
            return false;
        };
        let thread = session.thread.read(cx);
        thread
            .model()
            .is_some_and(|model| &model.provider_id() == provider)
            && thread
                .summarization_model()
                .is_none_or(|model| &model.provider_id() == provider)
    }

    pub fn active_turns(&self, cx: &App) -> Vec<ActiveTurn> {
        self.agent
            .read(cx)
            .sessions
            .values()
            .filter_map(|session| {
                let handle = session.acp_thread.upgrade()?;
                let thread = handle.read(cx);
                if thread.project() != &self.project || thread.parent_session_id().is_some() {
                    return None;
                }
                let thread_id = thread.session_id().0.as_ref();
                let hosted = self.threads.get(thread_id);
                let waiting = thread.is_waiting_for_confirmation()
                    || thread.pending_permission_requests().next().is_some();
                if !waiting
                    && thread.status() == ThreadStatus::Idle
                    && !thread.has_unsettled_submissions()
                    && hosted.is_none_or(|hosted| hosted.running().is_none())
                {
                    return None;
                }
                let submission = thread.latest_submission_id();
                let id = hosted
                    .and_then(|hosted| hosted.command.as_ref())
                    .filter(|command| command.submission == submission)
                    .map(|command| command.id)
                    .unwrap_or_else(|| {
                        // A follow-up from the laptop has no network command ID.
                        Uuid::from_u64_pair(
                            handle.entity_id().as_u64(),
                            submission.map_or(0, |id| id.as_u64()),
                        )
                    });
                Some(ActiveTurn {
                    id,
                    thread_id: thread_id.to_owned(),
                    title: thread
                        .title()
                        .map(|title| title.to_string())
                        .unwrap_or_else(|| "New Thread".into()),
                    status: if waiting {
                        HostStatus::WaitingForPermission
                    } else {
                        HostStatus::Running
                    },
                })
            })
            .collect()
    }

    pub(super) fn stop_local(&self, thread_id: &str, cx: &mut Context<Self>) -> Task<Result<()>> {
        let session = acp::SessionId::new(Arc::<str>::from(thread_id));
        let thread = self
            .agent
            .read(cx)
            .sessions
            .get(&session)
            .and_then(|session| session.acp_thread.upgrade())
            .filter(|thread| {
                thread.read(cx).project() == &self.project
                    && thread.read(cx).parent_session_id().is_none()
            });
        let Some(thread) = thread else {
            return Task::ready(Err(anyhow!("Thread is not hosted by this project")));
        };
        thread.update(cx, |thread, cx| thread.cancel(cx))
    }
}
