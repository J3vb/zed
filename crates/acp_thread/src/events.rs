use super::{AcpThread, ElicitationEntryId, PermissionRequestId, RetryStatus, SubmissionId};
use action_log::ActionLogTelemetry;
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use gpui::{Entity, EventEmitter, SharedString};
use std::error::Error;
use std::fmt::{Display, Formatter};
use std::ops::Range;
use std::path::PathBuf;
use std::process::ExitStatus;
use std::time::Duration;

impl From<&AcpThread> for ActionLogTelemetry {
    fn from(value: &AcpThread) -> Self {
        Self {
            agent_telemetry_id: value.connection().telemetry_id(),
            session_id: value.session_id().0.clone(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct ReportedTokenUsage {
    pub(super) activity_generation: u64,
    pub(super) output_tokens: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputTokensUpdate {
    Unchanged,
    /// New tokens to add to the turn's count.
    Add {
        activity_generation: u64,
        output_tokens: u64,
    },
    /// The turn's whole count, which the thread keeps.
    Snapshot {
        activity_generation: u64,
        output_tokens: u64,
    },
}

#[derive(Debug)]
pub enum AcpThreadEvent {
    StatusChanged,
    /// The parent's title, description, or capabilities for this subagent changed. Views that
    /// read them from the parent's side, such as its subagent card, observe this event.
    SubagentAssociationUpdated,
    /// Idle confirmed after unconfirmed or unknown activity, without completing
    /// foreground work.
    ActivityConfirmedIdle,
    SubmissionUpdated(SubmissionId),
    PromptUpdated,
    NewEntry,
    TitleUpdated,
    NoticesUpdated,
    TokenUsageUpdated(OutputTokensUpdate),
    EntryUpdated(usize),
    EntriesRemoved(Range<usize>),
    ToolAuthorizationRequested(PermissionRequestId),
    ToolAuthorizationReceived(PermissionRequestId),
    ElicitationRequested(ElicitationEntryId),
    /// The request left `Pending`; this does not imply delivery to its response waiter.
    ElicitationResponded(ElicitationEntryId),
    Retry(RetryStatus),
    /// A child session was registered; read it with [`AcpThread::subagent`].
    SubagentSpawned(acp_v2::SessionId),
    Stopped {
        activity_generation: u64,
        activity_duration: Option<Duration>,
        stop_reason: Option<acp_v2::StopReason>,
    },
    Error,
    ConnectionLost,
    LoadError(LoadError),
    PromptCapabilitiesUpdated,
    Refusal,
    AvailableCommandsUpdated(Vec<acp_v2::AvailableCommand>),
    ModeUpdated(acp_v2::SessionConfigValueId),
    ConfigOptionsUpdated(Vec<acp_v2::SessionConfigOption>),
    WorkingDirectoriesUpdated,
}

impl EventEmitter<AcpThreadEvent> for AcpThread {}

#[derive(Debug, Clone)]
pub enum TerminalProviderEvent {
    Created {
        terminal_id: acp_v1::TerminalId,
        label: String,
        cwd: Option<PathBuf>,
        output_byte_limit: Option<u64>,
        terminal: Entity<::terminal::Terminal>,
    },
    Output {
        terminal_id: acp_v1::TerminalId,
        data: Vec<u8>,
    },
    TitleChanged {
        terminal_id: acp_v1::TerminalId,
        title: String,
    },
    Exit {
        terminal_id: acp_v1::TerminalId,
        status: acp_v1::TerminalExitStatus,
    },
}

#[derive(PartialEq, Eq, Debug)]
pub enum ThreadStatus {
    Unconfirmed,
    Idle,
    Generating,
}

#[derive(Debug, Clone)]
pub enum LoadError {
    Unsupported {
        command: SharedString,
        current_version: SharedString,
        minimum_version: SharedString,
    },
    FailedToInstall(SharedString),
    Exited {
        status: ExitStatus,
        stderr: Option<SharedString>,
    },
    Other(SharedString),
}

impl Display for LoadError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::Unsupported {
                command: path,
                current_version,
                minimum_version,
            } => {
                write!(
                    f,
                    "version {current_version} from {path} is not supported (need at least {minimum_version})"
                )
            }
            LoadError::FailedToInstall(msg) => write!(f, "Failed to install: {msg}"),
            LoadError::Exited { status, .. } => write!(f, "Server exited with status {status}"),
            LoadError::Other(msg) => write!(f, "{msg}"),
        }
    }
}

impl Error for LoadError {}
