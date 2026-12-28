use acp_thread::{AgentThreadEntry, AssistantMessageChunk, ElicitationStatus, ThreadStatus};
use agent_client_protocol::v2::schema as acp;
use gpui::App;
use uuid::Uuid;

use super::{Execution, HostedThread};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostStatus {
    Idle,
    Running,
    WaitingForPermission,
    Completed,
    Cancelled,
    Failed,
}

impl HostStatus {
    pub fn is_active(self) -> bool {
        matches!(self, Self::Running | Self::WaitingForPermission)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ThreadSnapshot {
    pub thread_id: String,
    pub revision: Uuid,
    pub title: String,
    pub command_id: Option<Uuid>,
    pub status: HostStatus,
    pub text: String,
    pub permissions: Vec<PendingPermission>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPermission {
    pub id: String,
    pub title: String,
}

impl HostedThread {
    pub(super) fn title(&self, cx: &App) -> String {
        self.thread
            .read(cx)
            .title()
            .map(|title| title.to_string())
            .unwrap_or_else(|| "New Thread".to_owned())
    }

    pub(super) fn snapshot(&self, cx: &App) -> ThreadSnapshot {
        let thread = self.thread.read(cx);
        let mut permissions = thread
            .pending_permission_requests()
            .map(|request| {
                let title = request
                    .legacy_tool_call_id()
                    .and_then(|id| thread.tool_call(id))
                    .map(|(_, tool)| tool.label.read(cx).source().to_string())
                    .or_else(|| {
                        request
                            .generic_request()
                            .map(|request| request.title.to_string())
                    })
                    .unwrap_or_else(|| "Permission requested".to_owned());
                PendingPermission {
                    id: request.id.to_string(),
                    title,
                }
            })
            .collect::<Vec<_>>();
        let mut text = String::new();
        for entry in thread.entries() {
            match entry {
                AgentThreadEntry::AssistantMessage(message) => {
                    // Thoughts and raw tool parameters are not part of the shared transcript.
                    for chunk in &message.chunks {
                        if let AssistantMessageChunk::Message { block, .. } = chunk {
                            text.push_str("## Assistant\n\n");
                            text.push_str(&block.to_markdown(cx));
                            text.push_str("\n\n");
                        }
                    }
                }
                AgentThreadEntry::UserMessage(_) => text.push_str(&entry.to_markdown(cx)),
                AgentThreadEntry::ToolCall(tool) => {
                    text.push_str(&format!(
                        "**{}** ({})\n\n",
                        tool.label.read(cx).source(),
                        tool.status()
                    ));
                }
                AgentThreadEntry::Elicitation(id) => {
                    if let Some((_, request)) = thread.elicitation(id)
                        && matches!(request.status, ElicitationStatus::Pending { .. })
                    {
                        permissions.push(PendingPermission {
                            id: id.0.to_string(),
                            title: request.request.message.clone(),
                        });
                    }
                }
                AgentThreadEntry::SessionMessage(_) | AgentThreadEntry::ContextCompaction(_) => {}
            }
        }
        let command = self
            .command
            .as_ref()
            .filter(|command| command.submission == thread.latest_submission_id());
        let (status, error) = if thread.is_waiting_for_confirmation() || !permissions.is_empty() {
            (HostStatus::WaitingForPermission, None)
        } else if self.running().is_some()
            || thread.status() != ThreadStatus::Idle
            || thread.has_unsettled_submissions()
        {
            (HostStatus::Running, None)
        } else if let Some(Execution::Finished(status, error)) =
            command.map(|command| &command.execution)
        {
            (*status, error.clone())
        } else if let Some(error) = thread.local_execution_error() {
            (HostStatus::Failed, Some(error.to_string()))
        } else if let Some(acp::StateUpdate::Idle(idle)) = thread.foreground_state()
            && let Some(reason) = idle.stop_reason.as_ref()
        {
            outcome(reason)
        } else {
            (HostStatus::Idle, None)
        };
        ThreadSnapshot {
            thread_id: thread.session_id().0.to_string(),
            revision: self.revision,
            title: self.title(cx),
            command_id: command.map(|command| command.id),
            status,
            text,
            permissions,
            error,
        }
    }
}

pub(super) fn outcome(reason: &acp::StopReason) -> (HostStatus, Option<String>) {
    let error = match reason {
        acp::StopReason::EndTurn => return (HostStatus::Completed, None),
        acp::StopReason::Cancelled => return (HostStatus::Cancelled, None),
        acp::StopReason::MaxTokens => "The agent reached the token limit".to_owned(),
        acp::StopReason::MaxTurnRequests => "The agent reached the request limit".to_owned(),
        acp::StopReason::Refusal => "The agent declined the request".to_owned(),
        acp::StopReason::Error(reason) => reason
            .error
            .as_ref()
            .map(|error| error.to_string())
            .unwrap_or_else(|| "Agent execution failed".to_owned()),
        _ => "The agent returned an unknown stop reason".to_owned(),
    };
    (HostStatus::Failed, Some(error))
}
