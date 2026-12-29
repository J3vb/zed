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
    /// The number of messages sent to the agent.
    pub turn: usize,
    /// What the agent said since the last of them.
    pub answer: String,
    pub permissions: Vec<PendingPermission>,
    pub error: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingPermission {
    pub id: String,
    pub title: String,
}

/// The desktop receives a snapshot in one network frame of at most 8 MiB, and JSON
/// escaping can make text six times larger.
const MAX_TEXT_BYTES: usize = 1024 * 1024;
const TEXT_NOTICE: &str = "[Earlier messages omitted. Open the thread on the laptop.]\n\n";
const MAX_LABEL_BYTES: usize = 16 * 1024;
const MAX_ANSWER_BYTES: usize = 128 * 1024;

fn keep_end(mut text: String) -> String {
    if text.len() > MAX_TEXT_BYTES {
        let offset = text.ceil_char_boundary(text.len() - (MAX_TEXT_BYTES - TEXT_NOTICE.len()));
        text.replace_range(..offset, TEXT_NOTICE);
    }
    text
}

fn keep_start(mut text: String) -> String {
    if text.len() > MAX_LABEL_BYTES {
        text.truncate(text.floor_char_boundary(MAX_LABEL_BYTES - '…'.len_utf8()));
        text.push('…');
    }
    text
}

/// The end is cut, so a reader can tell what was added since the last time.
fn keep_answer(mut answer: String) -> String {
    answer.truncate(answer.floor_char_boundary(MAX_ANSWER_BYTES));
    answer
}

/// The answer itself, without the agent's thoughts, tools or subagents.
pub fn spoken_text(entry: &AgentThreadEntry, cx: &App) -> String {
    let AgentThreadEntry::AssistantMessage(message) = entry else {
        return String::new();
    };
    if message.is_subagent_output {
        return String::new();
    }
    message
        .chunks
        .iter()
        .filter_map(|chunk| match chunk {
            AssistantMessageChunk::Message { block, .. } => Some(block),
            AssistantMessageChunk::Thought { .. } => None,
        })
        .flat_map(|block| block.markdowns())
        .map(|markdown| markdown.read(cx).source().to_string())
        .collect::<Vec<_>>()
        .join("\n\n")
}

impl HostedThread {
    pub(super) fn title(&self, cx: &App) -> String {
        self.thread
            .read(cx)
            .title()
            .map(|title| keep_start(title.to_string()))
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
                    title: keep_start(title),
                }
            })
            .collect::<Vec<_>>();
        let mut text = String::new();
        let mut turn = 0;
        let mut answer = String::new();
        for entry in thread.entries() {
            if matches!(entry, AgentThreadEntry::UserMessage(_)) {
                turn += 1;
                answer.clear();
            }
            let spoken = spoken_text(entry, cx);
            if !spoken.is_empty() {
                if !answer.is_empty() {
                    answer.push_str("\n\n");
                }
                answer.push_str(&spoken);
            }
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
                            title: keep_start(request.request.message.clone()),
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
            text: keep_end(text),
            turn,
            answer: keep_answer(answer),
            permissions,
            error: error.map(keep_start),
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_transcripts_keep_their_end_and_fit_in_one_frame() {
        assert_eq!(keep_end("short".to_owned()), "short");

        let text = keep_end(format!("{}latest answer", "\u{1}é".repeat(MAX_TEXT_BYTES)));
        assert!(text.len() <= MAX_TEXT_BYTES);
        assert!(text.starts_with(TEXT_NOTICE));
        assert!(text.ends_with("latest answer"));
        let encoded = serde_json::to_vec(&text).expect("encode transcript");
        assert!(encoded.len() < 8 * 1024 * 1024);

        let label = keep_start("é".repeat(MAX_LABEL_BYTES));
        assert!(label.len() <= MAX_LABEL_BYTES);
        assert!(label.ends_with('…'));
    }
}
