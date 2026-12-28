use super::{
    NativeAgentConnection, NativeAgentModelSelector, NativeAgentSessionList,
    NativeAgentSessionTruncate, NativeRetryAction, UserMessageContent, ZED_AGENT_ID,
};
use acp_thread::{AgentModelSelector, AgentSessionList, ClientUserMessageId};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result, anyhow};
use gpui::{App, AppContext, Context, Entity, SharedString, Task};
use project::{AgentId, Project};
use std::any::Any;
use std::rc::Rc;
use util::path_list::PathList;

struct NativeSessionSubmissions {
    connection: NativeAgentConnection,
    session_id: acp_v2::SessionId,
}

impl acp_thread::ReceiptSessionSubmissions for NativeSessionSubmissions {
    fn submit(
        &self,
        content: Vec<acp_v2::ContentBlock>,
        cx: &mut Context<acp_thread::AcpThread>,
    ) -> acp_thread::ReceiptSubmission {
        self.connection
            .submit_native(self.session_id.clone(), Some(content), cx)
            .0
            .into()
    }

    fn supports_retry(&self) -> bool {
        true
    }

    fn retry(&self, cx: &mut Context<acp_thread::AcpThread>) -> acp_thread::ReceiptSubmission {
        self.connection
            .submit_native(self.session_id.clone(), None, cx)
            .0
            .into()
    }
}

impl acp_thread::AgentConnection for NativeAgentConnection {
    fn agent_id(&self) -> AgentId {
        ZED_AGENT_ID.clone()
    }

    fn telemetry_id(&self) -> SharedString {
        "zed".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut App,
    ) -> Task<Result<Entity<acp_thread::AcpThread>>> {
        log::debug!("Creating new thread for project at: {work_dirs:?}");
        Task::ready(Ok(self
            .0
            .update(cx, |agent, cx| agent.new_session(project, cx))))
    }

    fn supports_load_session(&self) -> bool {
        true
    }

    fn load_session(
        self: Rc<Self>,
        session_id: acp_v2::SessionId,
        project: Entity<Project>,
        _work_dirs: PathList,
        title: Option<SharedString>,
        cx: &mut App,
    ) -> Task<Result<Entity<acp_thread::AcpThread>>> {
        let load = self
            .0
            .update(cx, |agent, cx| agent.open_thread(session_id, project, cx));
        cx.spawn(async move |cx| {
            let thread = load.await?;
            if let Some(title) = title {
                thread.update(cx, |thread, cx| {
                    if thread.title().is_none() {
                        thread.set_provisional_title(title, cx);
                    }
                });
            }
            Ok(thread)
        })
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &[] // No auth for in-process
    }

    fn authenticate(&self, _method: acp_v2::AuthMethodId, _cx: &mut App) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }

    fn model_selector(&self, session_id: &acp_v2::SessionId) -> Option<Rc<dyn AgentModelSelector>> {
        Some(Rc::new(NativeAgentModelSelector {
            session_id: session_id.clone(),
            connection: self.clone(),
        }) as Rc<dyn AgentModelSelector>)
    }

    fn receipt_submissions(
        &self,
        session_id: &acp_v2::SessionId,
        _cx: &App,
    ) -> Option<Rc<dyn acp_thread::ReceiptSessionSubmissions>> {
        Some(Rc::new(NativeSessionSubmissions {
            connection: self.clone(),
            session_id: session_id.clone(),
        }))
    }

    fn validate_prompt_content(&self, content: &[acp_v2::ContentBlock]) -> Result<()> {
        content
            .iter()
            .try_for_each(UserMessageContent::validate_content_block)
    }

    fn cancel(&self, session_id: &acp_v2::SessionId, cx: &mut App) -> Result<()> {
        log::info!("Cancelling on session: {}", session_id);
        self.0.update(cx, |agent, _cx| {
            agent.cancel_session(session_id);
        });
        Ok(())
    }

    fn truncate(
        &self,
        session_id: &acp_v2::SessionId,
        cx: &App,
    ) -> Option<Rc<dyn acp_thread::AgentSessionTruncate>> {
        self.0.read_with(cx, |agent, _cx| {
            agent.sessions.get(session_id).map(|session| {
                Rc::new(NativeAgentSessionTruncate {
                    thread: session.thread.clone(),
                    acp_thread: session.acp_thread.clone(),
                }) as _
            })
        })
    }

    fn set_title(
        &self,
        session_id: &acp_v2::SessionId,
        title: SharedString,
        cx: &mut App,
    ) -> Option<Task<Result<SharedString>>> {
        let thread = self.0.read(cx).sessions.get(session_id)?.thread.clone();
        if thread.read(cx).is_subagent() {
            return None;
        }
        thread.update(cx, |thread, cx| thread.set_title(title.clone(), cx));
        Some(Task::ready(Ok(title)))
    }

    fn session_list(&self, cx: &mut App) -> Option<Rc<dyn AgentSessionList>> {
        let thread_store = self.0.read(cx).thread_store.clone();
        Some(Rc::new(NativeAgentSessionList::new(thread_store, cx)) as _)
    }

    fn telemetry(&self) -> Option<Rc<dyn acp_thread::AgentTelemetry>> {
        Some(Rc::new(self.clone()) as Rc<dyn acp_thread::AgentTelemetry>)
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

impl NativeAgentConnection {
    pub(super) fn execute_retry_action(
        &self,
        session_id: acp_v2::SessionId,
        message_id: ClientUserMessageId,
        retry_action: Option<NativeRetryAction>,
        cx: &mut App,
    ) -> Task<Result<acp_v2::StopReason>> {
        match retry_action {
            Some(NativeRetryAction::Prompt(content)) => self.execute_prompt(
                message_id,
                acp_v2::PromptRequest::new(session_id, content),
                cx,
            ),
            Some(NativeRetryAction::Mcp {
                prompt_name,
                server_id,
                arguments,
                content,
            }) => self.0.update(cx, |agent, cx| {
                agent.send_mcp_prompt(
                    message_id,
                    session_id,
                    prompt_name,
                    server_id,
                    arguments,
                    content,
                    cx,
                )
            }),
            Some(NativeRetryAction::Skill { skill, content }) => self.0.update(cx, |agent, cx| {
                agent.send_skill_invocation(message_id, session_id, skill, content, cx)
            }),
            Some(NativeRetryAction::Compact) => self.0.update(cx, |agent, cx| {
                agent.send_compact_command(message_id, session_id, cx)
            }),
            None => self.run_turn(session_id, cx, |thread, cx| {
                thread.update(cx, |thread, cx| thread.resume(cx))
            }),
        }
    }

    fn execute_prompt(
        &self,
        client_user_message_id: acp_thread::ClientUserMessageId,
        params: acp_v2::PromptRequest,
        cx: &mut App,
    ) -> Task<Result<acp_v2::StopReason>> {
        let session_id = params.session_id.clone();
        log::info!("Received prompt request for session: {}", session_id);
        log::debug!("Prompt blocks count: {}", params.prompt.len());

        let Some(project_state) = self.0.read(cx).session_project_state(&session_id) else {
            log::error!("Session not found in prompt: {}", session_id);
            if self.0.read(cx).sessions.contains_key(&session_id) {
                log::error!(
                    "Session found in sessions map, but not in project state: {}",
                    session_id
                );
            }
            return Task::ready(Err(anyhow::anyhow!("Session not found")));
        };

        if let Err(error) =
            acp_thread::AgentConnection::validate_prompt_content(self, &params.prompt)
        {
            return Task::ready(Err(error));
        }

        let path_style = project_state.project.read(cx).path_style(cx);
        let agent = self.0.downgrade();
        let prepared_session_id = session_id.clone();
        self.run_turn(session_id, cx, move |thread, cx| {
            let content = params
                .prompt
                .into_iter()
                .map(|block| UserMessageContent::from_content_block(block, path_style))
                .collect::<Result<Vec<_>>>()?;
            log::debug!("Converted prompt to message: {} chars", content.len());
            log::debug!("Client user message id: {:?}", client_user_message_id);
            log::debug!("Message content: {:?}", content);

            thread.update(cx, |thread, cx| {
                thread.upsert_user_message(client_user_message_id, content.into(), cx)
            });
            agent.update(cx, |agent, _cx| {
                agent.mark_execution_history_prepared(&prepared_session_id)
            })??;
            thread.update(cx, |thread, cx| thread.send_existing(cx))
        })
    }
}

impl acp_thread::AgentTelemetry for NativeAgentConnection {
    fn thread_data(
        &self,
        session_id: &acp_v2::SessionId,
        cx: &mut App,
    ) -> Task<Result<serde_json::Value>> {
        let Some(session) = self.0.read(cx).sessions.get(session_id) else {
            return Task::ready(Err(anyhow!("Session not found")));
        };

        let task = session.thread.read(cx).to_db(cx);
        cx.background_spawn(async move {
            serde_json::to_value(task.await).context("Failed to serialize thread")
        })
    }
}
