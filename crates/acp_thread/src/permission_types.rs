use super::{PermissionOptions, tool_status_from_v1};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use futures::channel::oneshot;
use gpui::Entity;
use language::{Anchor, Buffer};
use project::AgentLocation;
use serde::{Deserialize, Serialize};
use std::fmt::{Display, Formatter};
use uuid::Uuid;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PermissionRequestId(pub(super) Uuid);

impl Display for PermissionRequestId {
    fn fmt(&self, formatter: &mut Formatter<'_>) -> std::fmt::Result {
        Display::fmt(&self.0, formatter)
    }
}

#[derive(Debug)]
pub struct PermissionRequest {
    pub id: PermissionRequestId,
    pub(super) data: PermissionRequestData,
}

#[derive(Debug)]
pub(super) enum PermissionRequestData {
    LegacyTool {
        tool_call_id: acp_v2::ToolCallId,
        options: PermissionOptions,
        kind: AuthorizationKind,
        respond_tx: oneshot::Sender<RequestPermissionOutcome>,
    },
    Generic {
        request: acp_v2::RequestPermissionRequest,
        respond_tx: oneshot::Sender<acp_v2::RequestPermissionOutcome>,
    },
}

impl PermissionRequest {
    pub fn legacy_tool_call_id(&self) -> Option<&acp_v2::ToolCallId> {
        match &self.data {
            PermissionRequestData::LegacyTool { tool_call_id, .. } => Some(tool_call_id),
            PermissionRequestData::Generic { .. } => None,
        }
    }

    pub fn legacy_options(&self) -> Option<&PermissionOptions> {
        match &self.data {
            PermissionRequestData::LegacyTool { options, .. } => Some(options),
            PermissionRequestData::Generic { .. } => None,
        }
    }

    pub fn legacy_kind(&self) -> Option<AuthorizationKind> {
        match &self.data {
            PermissionRequestData::LegacyTool { kind, .. } => Some(*kind),
            PermissionRequestData::Generic { .. } => None,
        }
    }

    pub fn generic_request(&self) -> Option<&acp_v2::RequestPermissionRequest> {
        match &self.data {
            PermissionRequestData::LegacyTool { .. } => None,
            PermissionRequestData::Generic { request, .. } => Some(request),
        }
    }
}

// Separate so we can hold a strong reference to the buffer
// for saving on the thread
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ResolvedLocation {
    pub(super) buffer: Entity<Buffer>,
    pub(super) position: Anchor,
}

impl From<&ResolvedLocation> for AgentLocation {
    fn from(value: &ResolvedLocation) -> Self {
        Self {
            buffer: value.buffer.downgrade(),
            position: value.position,
        }
    }
}

#[derive(Debug, Clone)]
pub enum SelectedPermissionParams {
    Terminal { patterns: Vec<String> },
}

#[derive(Debug, Clone)]
pub struct SelectedPermissionOutcome {
    pub option_id: acp_v2::PermissionOptionId,
    pub option_kind: acp_v2::PermissionOptionKind,
    pub params: Option<SelectedPermissionParams>,
}

impl SelectedPermissionOutcome {
    pub fn new(
        option_id: acp_v2::PermissionOptionId,
        option_kind: acp_v2::PermissionOptionKind,
    ) -> Self {
        Self {
            option_id,
            option_kind,
            params: None,
        }
    }

    pub fn params(mut self, params: Option<SelectedPermissionParams>) -> Self {
        self.params = params;
        self
    }
}

#[derive(Clone, Debug)]
pub enum RequestPermissionOutcome {
    Cancelled,
    InterruptedByFollowUp,
    Selected(SelectedPermissionOutcome),
}

/// What a `WaitingForConfirmation` prompt represents semantically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AuthorizationKind {
    /// The user is granting or denying permission for the tool call to
    /// proceed. The selected `PermissionOptionKind` determines whether the
    /// tool call transitions to `InProgress` (allow) or `Rejected` (reject).
    /// This is the default for tool authorization prompts.
    PermissionGrant,
    /// The user is choosing between actions for the tool to take next
    /// (for example, "Save" vs "Discard" before editing a dirty buffer).
    /// The tool call always transitions to `InProgress` regardless of the
    /// selected `PermissionOptionKind`; the caller interprets the chosen
    /// `option_id` to decide what to do.
    ActionChoice,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ToolCallStatus {
    /// The tool call hasn't started running yet, but we start showing it to
    /// the user.
    Pending,
    /// The tool call is waiting for confirmation from the user.
    WaitingForConfirmation,
    /// The tool call is currently running.
    InProgress,
    /// The tool call has started but is not running now, until something resumes it.
    Paused,
    /// The tool call completed successfully.
    Completed,
    /// The tool call failed.
    Failed,
    /// The user rejected the tool call.
    Rejected,
    /// The user canceled generation so the tool call was canceled.
    Canceled,
}

impl From<acp_v1::ToolCallStatus> for ToolCallStatus {
    fn from(status: acp_v1::ToolCallStatus) -> Self {
        Self::from_reported(tool_status_from_v1(status).as_ref()).unwrap_or(Self::Pending)
    }
}

/// Lets v1 handlers answer an unknown terminal with `-32002`, as the protocol's error page asks.
/// The data mirrors the `sessionId` that the error page specifies for unknown sessions.
pub(super) fn terminal_not_found(terminal_id: &acp_v2::TerminalId) -> anyhow::Error {
    acp_v1::Error::from(acp_v1::ErrorCode::ResourceNotFound)
        .data(serde_json::json!({ "terminalId": terminal_id.0.as_ref() }))
        .into()
}

impl ToolCallStatus {
    pub(super) fn from_reported(status: Option<&acp_v2::ToolCallStatus>) -> Option<Self> {
        match status? {
            acp_v2::ToolCallStatus::Pending => Some(Self::Pending),
            acp_v2::ToolCallStatus::InProgress => Some(Self::InProgress),
            acp_v2::ToolCallStatus::Paused => Some(Self::Paused),
            acp_v2::ToolCallStatus::Completed => Some(Self::Completed),
            acp_v2::ToolCallStatus::Failed => Some(Self::Failed),
            acp_v2::ToolCallStatus::Cancelled => Some(Self::Canceled),
            // The protocol says to treat an unrecognized status as still in progress.
            _ => Some(Self::InProgress),
        }
    }

    pub(super) fn as_acp_status(&self) -> Option<acp_v2::ToolCallStatus> {
        match self {
            ToolCallStatus::Pending => Some(acp_v2::ToolCallStatus::Pending),
            ToolCallStatus::InProgress => Some(acp_v2::ToolCallStatus::InProgress),
            ToolCallStatus::Paused => Some(acp_v2::ToolCallStatus::Paused),
            ToolCallStatus::Completed => Some(acp_v2::ToolCallStatus::Completed),
            ToolCallStatus::Failed => Some(acp_v2::ToolCallStatus::Failed),
            // A new authorization can retry a locally canceled tool; the
            // incoming request then supplies its continuation status.
            ToolCallStatus::Canceled => None,
            ToolCallStatus::WaitingForConfirmation | ToolCallStatus::Rejected => None,
        }
    }

    pub(super) fn status_after_permission_grant(status: acp_v2::ToolCallStatus) -> ToolCallStatus {
        match Self::from_reported(Some(&status)).unwrap_or(Self::Pending) {
            ToolCallStatus::Pending => ToolCallStatus::InProgress,
            status => status,
        }
    }
}

impl Display for ToolCallStatus {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{}",
            match self {
                ToolCallStatus::Pending => "Pending",
                ToolCallStatus::WaitingForConfirmation => "Waiting for confirmation",
                ToolCallStatus::InProgress => "In Progress",
                ToolCallStatus::Paused => "Paused",
                ToolCallStatus::Completed => "Completed",
                ToolCallStatus::Failed => "Failed",
                ToolCallStatus::Rejected => "Rejected",
                ToolCallStatus::Canceled => "Canceled",
            }
        )
    }
}
