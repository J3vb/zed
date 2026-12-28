use super::{
    MetadataUpdate, PermissionRequestId, PreparedToolCallContent, SandboxAuthorizationDetails,
    SandboxFallbackAuthorizationDetails, SandboxNotAppliedReason, SubagentSessionInfo, Terminal,
    ToolCallContent, ToolCallStatus, markdown_for_raw_output,
    sandbox_authorization_details_from_meta, sandbox_fallback_authorization_details_from_meta,
    sandbox_not_applied_from_meta, subagent_session_info_from_meta, tool_name_from_meta,
};
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Result, anyhow};
use gpui::{AppContext, Entity, SharedString};
use language::LanguageRegistry;
use markdown::Markdown;
use project::AgentLocation;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use ui::App;
use util::markdown::MarkdownEscaped;

/// Native tools can supply relative paths, unlike v2 protocol locations.
/// Keep the raw path here; resolved editor locations are a separate projection.
#[derive(Clone, Debug, Eq)]
pub struct ToolCallLocation {
    pub path: PathBuf,
    pub line: Option<u32>,
    pub meta: Option<acp_v2::Meta>,
}

impl PartialEq for ToolCallLocation {
    fn eq(&self, other: &Self) -> bool {
        // Path equality compares components, hiding changes to the raw spelling.
        self.path.as_os_str() == other.path.as_os_str()
            && self.line == other.line
            && self.meta == other.meta
    }
}

impl From<acp_v1::ToolCallLocation> for ToolCallLocation {
    fn from(location: acp_v1::ToolCallLocation) -> Self {
        Self {
            path: location.path,
            line: location.line,
            meta: location.meta,
        }
    }
}

impl From<acp_v2::ToolCallLocation> for ToolCallLocation {
    fn from(location: acp_v2::ToolCallLocation) -> Self {
        Self {
            path: location.path.0,
            line: location.line.map(std::num::NonZeroU32::get),
            meta: location.meta,
        }
    }
}

#[derive(Debug)]
pub struct ToolCall {
    pub id: acp_v2::ToolCallId,
    pub label: Entity<Markdown>,
    pub(super) origin: ToolCallOrigin,
    pub(super) title: Option<SharedString>,
    pub name: Option<SharedString>,
    pub reported_kind: Option<acp_v2::ToolKind>,
    pub reported_status: Option<acp_v2::ToolCallStatus>,
    pub meta: Option<acp_v2::Meta>,
    pub(super) structured_content: Vec<ToolCallContent>,
    pub(super) local_status: Option<ToolCallStatus>,
    pub(super) authorization: Option<PermissionRequestId>,
    pub locations: Vec<ToolCallLocation>,
    pub resolved_locations: Vec<Option<AgentLocation>>,
    pub raw_input: Option<serde_json::Value>,
    pub raw_input_markdown: Option<Entity<Markdown>>,
    pub raw_output: Option<serde_json::Value>,
    pub(super) raw_output_content: Option<Box<ToolCallContent>>,
    /// Whether the agent accepts `tool_call/cancel` for this tool call.
    pub(super) advertises_cancel: bool,
    pub tool_name: Option<SharedString>,
    pub subagent_session_info: Option<SubagentSessionInfo>,
    pub sandbox_authorization_details: Option<SandboxAuthorizationDetails>,
    pub sandbox_fallback_authorization_details: Option<SandboxFallbackAuthorizationDetails>,
    /// Why this terminal command ran without the OS sandbox even though
    /// sandboxing was active (see [`SANDBOX_NOT_APPLIED_META_KEY`]). `None` when
    /// the command was sandboxed normally (or sandboxing was off).
    pub sandbox_not_applied: Option<SandboxNotAppliedReason>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ToolCallOrigin {
    AcpV1,
    AcpV2,
    Native,
}

impl ToolCallOrigin {
    pub(super) fn plain_label(self, title: Option<&SharedString>, kind: &acp_v2::ToolKind) -> bool {
        self == Self::AcpV2 || title.is_none() || *kind == acp_v2::ToolKind::Execute
    }
}

pub(super) struct ToolCallPatch {
    pub(super) title: MaybeUndefined<String>,
    pub(super) name: MaybeUndefined<String>,
    pub(super) kind: MaybeUndefined<acp_v2::ToolKind>,
    pub(super) status: MaybeUndefined<acp_v2::ToolCallStatus>,
    pub(super) content: MaybeUndefined<ToolContentPatch>,
    pub(super) locations: MaybeUndefined<Vec<ToolCallLocation>>,
    pub(super) raw_input: MaybeUndefined<serde_json::Value>,
    pub(super) raw_output: MaybeUndefined<serde_json::Value>,
    pub(super) capabilities: MaybeUndefined<acp_v2::ToolCallCapabilities>,
    pub(super) meta: ToolMetadataPatch,
}

pub(super) enum ToolContentPatch {
    V1(Vec<acp_v1::ToolCallContent>),
    V2(Vec<acp_v2::ToolCallContent>),
}

#[derive(Clone, Copy)]
pub(super) struct ToolTerminalResolver<'a> {
    pub(super) terminals: &'a HashMap<acp_v2::TerminalId, Entity<Terminal>>,
    pub(super) client_managed_only: bool,
}

impl<'a> ToolTerminalResolver<'a> {
    pub(super) fn registered(terminals: &'a HashMap<acp_v2::TerminalId, Entity<Terminal>>) -> Self {
        Self {
            terminals,
            client_managed_only: false,
        }
    }

    pub(super) fn resolve(self, id: &acp_v2::TerminalId, cx: &App) -> Result<Entity<Terminal>> {
        let terminal = self
            .terminals
            .get(id)
            .cloned()
            .ok_or_else(|| anyhow!("Terminal with id `{id}` not found"))?;
        if self.client_managed_only {
            // Process ownership survives completion and does not depend on
            // whether the renderer still has an active PTY.
            anyhow::ensure!(
                terminal.read(cx).is_process_backed(),
                "Client-managed tool content cannot reference an agent-owned display terminal"
            );
        }
        Ok(terminal)
    }
}

impl ToolContentPatch {
    pub(super) fn prepare(
        self,
        origin: ToolCallOrigin,
        terminals: ToolTerminalResolver<'_>,
        cx: &App,
    ) -> Result<Vec<PreparedToolCallContent>> {
        match self {
            Self::V1(content) => PreparedToolCallContent::prepare(content, terminals, cx),
            Self::V2(content) => {
                PreparedToolCallContent::prepare_v2(content, origin, terminals, cx)
            }
        }
    }
}

pub(super) enum ToolMetadataPatch {
    Legacy(Option<acp_v1::Meta>),
    Protocol(MaybeUndefined<acp_v2::Meta>),
}

pub(super) fn legacy_tool_field<T>(value: Option<T>) -> MaybeUndefined<T> {
    value.map(MaybeUndefined::Value).unwrap_or_default()
}

pub(super) fn tool_kind_from_v1(kind: acp_v1::ToolKind) -> Option<acp_v2::ToolKind> {
    Some(match kind {
        acp_v1::ToolKind::Read => acp_v2::ToolKind::Read,
        acp_v1::ToolKind::Edit => acp_v2::ToolKind::Edit,
        acp_v1::ToolKind::Delete => acp_v2::ToolKind::Delete,
        acp_v1::ToolKind::Move => acp_v2::ToolKind::Move,
        acp_v1::ToolKind::Search => acp_v2::ToolKind::Search,
        acp_v1::ToolKind::Execute => acp_v2::ToolKind::Execute,
        acp_v1::ToolKind::Think => acp_v2::ToolKind::Think,
        acp_v1::ToolKind::Fetch => acp_v2::ToolKind::Fetch,
        acp_v1::ToolKind::SwitchMode => acp_v2::ToolKind::SwitchMode,
        acp_v1::ToolKind::Other => acp_v2::ToolKind::Other,
        _ => return None,
    })
}

pub(super) fn tool_status_from_v1(
    status: acp_v1::ToolCallStatus,
) -> Option<acp_v2::ToolCallStatus> {
    Some(match status {
        acp_v1::ToolCallStatus::Pending => acp_v2::ToolCallStatus::Pending,
        acp_v1::ToolCallStatus::InProgress => acp_v2::ToolCallStatus::InProgress,
        acp_v1::ToolCallStatus::Completed => acp_v2::ToolCallStatus::Completed,
        acp_v1::ToolCallStatus::Failed => acp_v2::ToolCallStatus::Failed,
        _ => return None,
    })
}

impl ToolCallPatch {
    pub(super) fn legacy(fields: acp_v1::ToolCallUpdateFields, meta: Option<acp_v1::Meta>) -> Self {
        Self {
            title: legacy_tool_field(fields.title),
            name: legacy_tool_field(fields.name),
            kind: legacy_tool_field(fields.kind.and_then(tool_kind_from_v1)),
            status: legacy_tool_field(fields.status.and_then(tool_status_from_v1)),
            content: legacy_tool_field(fields.content.map(ToolContentPatch::V1)),
            locations: legacy_tool_field(
                fields
                    .locations
                    .map(|locations| locations.into_iter().map(Into::into).collect()),
            ),
            raw_input: legacy_tool_field(fields.raw_input),
            raw_output: legacy_tool_field(fields.raw_output),
            capabilities: MaybeUndefined::Undefined,
            meta: ToolMetadataPatch::Legacy(meta),
        }
    }

    pub(super) fn protocol(update: acp_v2::ToolCallUpdate) -> Self {
        Self {
            title: update.title,
            name: update.name,
            kind: update.kind,
            status: update.status,
            content: update.content.map_value(ToolContentPatch::V2),
            locations: update
                .locations
                .map_value(|locations| locations.into_iter().map(Into::into).collect()),
            raw_input: update.raw_input,
            raw_output: update.raw_output,
            capabilities: update.capabilities,
            meta: ToolMetadataPatch::Protocol(update.meta),
        }
    }
}

impl ToolCall {
    pub(super) fn from_acp(
        tool_call: acp_v1::ToolCall,
        status: Option<ToolCallStatus>,
        language_registry: Arc<LanguageRegistry>,
        terminals: &HashMap<acp_v2::TerminalId, Entity<Terminal>>,
        cx: &mut App,
    ) -> Result<Self> {
        let update = acp_v1::ToolCallUpdate::from(tool_call);
        let mut call = Self::from_patch(
            acp_v2::ToolCallId::new(update.tool_call_id.0),
            ToolCallPatch::legacy(update.fields, update.meta),
            ToolCallOrigin::AcpV1,
            language_registry,
            ToolTerminalResolver::registered(terminals),
            cx,
        )?;
        if let Some(status) = status {
            call.set_legacy_status(status);
        }
        Ok(call)
    }

    pub(super) fn from_patch(
        id: acp_v2::ToolCallId,
        patch: ToolCallPatch,
        origin: ToolCallOrigin,
        language_registry: Arc<LanguageRegistry>,
        terminals: ToolTerminalResolver<'_>,
        cx: &mut App,
    ) -> Result<Self> {
        let content = patch
            .content
            .take()
            .map(|content| content.prepare(origin, terminals, cx))
            .transpose()?
            .unwrap_or_default()
            .into_iter()
            .map(|item| ToolCallContent::from_prepared(item, &language_registry, cx))
            .collect();
        let title = patch.title.take().map(SharedString::from);
        let name = patch.name.take().map(SharedString::from);
        let kind = patch.kind.take();
        let raw_input = patch.raw_input.take();
        let raw_input_markdown = raw_input
            .as_ref()
            .and_then(|input| markdown_for_raw_output(input, &language_registry, cx));
        let meta = match patch.meta {
            ToolMetadataPatch::Legacy(meta) => meta,
            ToolMetadataPatch::Protocol(meta) => {
                let mut stored = None;
                MetadataUpdate::V2(meta).apply(&mut stored);
                stored
            }
        };
        let tool_name = name.clone().or_else(|| tool_name_from_meta(&meta));
        let subagent_session_info = subagent_session_info_from_meta(&meta);
        let sandbox_authorization_details = sandbox_authorization_details_from_meta(&meta);
        let sandbox_fallback_authorization_details =
            sandbox_fallback_authorization_details_from_meta(&meta);
        let sandbox_not_applied = sandbox_not_applied_from_meta(&meta);
        let label = Self::new_label(
            origin,
            title.as_ref().filter(|title| !title.trim().is_empty()),
            tool_name.as_ref(),
            kind.as_ref().unwrap_or(&acp_v2::ToolKind::Other),
            language_registry.clone(),
            cx,
        );

        let mut result = Self {
            id,
            label,
            origin,
            title,
            name,
            reported_kind: kind,
            reported_status: patch.status.take(),
            meta,
            structured_content: content,
            locations: patch.locations.take().unwrap_or_default(),
            resolved_locations: Vec::default(),
            local_status: None,
            authorization: None,
            raw_input,
            raw_input_markdown,
            raw_output: patch.raw_output.take(),
            raw_output_content: None,
            advertises_cancel: patch
                .capabilities
                .as_opt_ref()
                .flatten()
                .is_some_and(|capabilities| capabilities.cancel.is_some()),
            tool_name,
            subagent_session_info,
            sandbox_authorization_details,
            sandbox_fallback_authorization_details,
            sandbox_not_applied,
        };
        result.update_raw_output_content(&language_registry, cx);
        Ok(result)
    }

    pub fn kind(&self) -> &acp_v2::ToolKind {
        self.reported_kind
            .as_ref()
            .unwrap_or(&acp_v2::ToolKind::Other)
    }

    pub fn status(&self) -> ToolCallStatus {
        if self.authorization.is_some() {
            ToolCallStatus::WaitingForConfirmation
        } else {
            self.underlying_status()
        }
    }

    pub fn authorization_id(&self) -> Option<PermissionRequestId> {
        self.authorization
    }

    /// Whether Zed may stop this tool call with `tool_call/cancel`: the agent advertises it
    /// and the tool call hasn't finished.
    pub fn can_cancel(&self) -> bool {
        self.advertises_cancel
            && matches!(
                self.underlying_status(),
                ToolCallStatus::Pending | ToolCallStatus::InProgress | ToolCallStatus::Paused
            )
    }

    pub(super) fn underlying_status(&self) -> ToolCallStatus {
        self.local_status
            .or_else(|| ToolCallStatus::from_reported(self.reported_status.as_ref()))
            .unwrap_or(ToolCallStatus::Pending)
    }

    pub(super) fn permission_status(&self) -> Option<acp_v2::ToolCallStatus> {
        self.local_status
            .or_else(|| ToolCallStatus::from_reported(self.reported_status.as_ref()))
            .and_then(|status| status.as_acp_status())
    }

    pub(super) fn set_legacy_status(&mut self, status: ToolCallStatus) {
        self.local_status = (Some(status)
            != ToolCallStatus::from_reported(self.reported_status.as_ref()))
        .then_some(status);
    }

    pub(super) fn set_local_status(&mut self, status: ToolCallStatus) {
        // An explicit decision survives a later clear of reported information,
        // even if the two statuses happen to agree right now.
        self.local_status = Some(status);
    }

    pub(super) fn effective_title(&self) -> Option<&SharedString> {
        self.title.as_ref().filter(|title| !title.trim().is_empty())
    }

    pub(super) fn label_text(
        origin: ToolCallOrigin,
        title: Option<&SharedString>,
        tool_name: Option<&SharedString>,
        kind: &acp_v2::ToolKind,
    ) -> SharedString {
        let Some(title) = title else {
            return tool_name
                .filter(|name| !name.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| "Tool call".into());
        };

        if origin == ToolCallOrigin::AcpV2 || kind == &acp_v2::ToolKind::Execute {
            title.clone()
        } else if kind == &acp_v2::ToolKind::Edit {
            MarkdownEscaped(title).to_string().into()
        } else if let Some((first_line, _)) = title.split_once('\n') {
            (first_line.to_owned() + "…").into()
        } else {
            title.clone()
        }
    }

    pub(super) fn new_label(
        origin: ToolCallOrigin,
        title: Option<&SharedString>,
        tool_name: Option<&SharedString>,
        kind: &acp_v2::ToolKind,
        language_registry: Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Entity<Markdown> {
        let text = Self::label_text(origin, title, tool_name, kind);
        cx.new(|cx| {
            if origin.plain_label(title, kind) {
                Markdown::new_text(text, cx)
            } else {
                Markdown::new(text, Some(language_registry), None, cx)
            }
        })
    }
}
