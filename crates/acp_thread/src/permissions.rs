use super::{
    AcpThread, AcpThreadEvent, AuthorizationKind, PermissionOptions, PermissionRequest,
    PermissionRequestData, PermissionRequestId, RequestPermissionOutcome,
    SelectedPermissionOutcome, ToolCallStatus, tool_status_from_v1,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result};
use collections::HashSet;
use futures::channel::oneshot;
use gpui::{Context, Task};
use uuid::Uuid;

impl AcpThread {
    pub fn permission_request(&self, id: PermissionRequestId) -> Option<&PermissionRequest> {
        self.permission_requests.get(&id)
    }

    pub fn permission_request_for_tool(
        &self,
        tool_call_id: &acp_v2::ToolCallId,
    ) -> Option<&PermissionRequest> {
        let (_, call) = self.tool_call(tool_call_id)?;
        self.permission_request(call.authorization_id()?)
    }

    pub fn pending_permission_requests(&self) -> impl Iterator<Item = &PermissionRequest> {
        self.permission_requests.values()
    }

    pub fn request_permission(
        &mut self,
        request: acp_v2::RequestPermissionRequest,
        cx: &mut Context<Self>,
    ) -> Result<(PermissionRequestId, Task<acp_v2::RequestPermissionOutcome>)> {
        anyhow::ensure!(
            request.session_id == self.session_info.session_id,
            "Permission request belongs to a different session"
        );
        anyhow::ensure!(
            !request.options.is_empty(),
            "Permission request has no offered options"
        );
        let mut option_ids = HashSet::default();
        anyhow::ensure!(
            request
                .options
                .iter()
                .all(|option| option_ids.insert(&option.option_id)),
            "Permission request has duplicate option IDs"
        );
        // The protocol applies a tool call subject exactly like a `tool_call_update`, before
        // the prompt is shown, so the request can anchor to the tool call it describes.
        if let Some(acp_v2::RequestPermissionSubject::ToolCall(subject)) = &request.subject {
            self.upsert_wire_tool_call(subject.tool_call.clone(), cx)?;
        }

        let (respond_tx, receiver) = oneshot::channel();
        let id = PermissionRequestId(Uuid::new_v4());
        self.permission_requests.insert(
            id,
            PermissionRequest {
                id,
                data: PermissionRequestData::Generic {
                    request,
                    respond_tx,
                },
            },
        );
        cx.emit(AcpThreadEvent::ToolAuthorizationRequested(id));
        Ok((
            id,
            cx.spawn(async move |_, _| {
                receiver
                    .await
                    .unwrap_or(acp_v2::RequestPermissionOutcome::Cancelled(
                        Default::default(),
                    ))
            }),
        ))
    }

    pub fn select_permission_option(
        &mut self,
        id: PermissionRequestId,
        option_id: acp_v2::PermissionOptionId,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self
            .permission_request(id)
            .and_then(PermissionRequest::generic_request)
        else {
            return;
        };
        if !request
            .options
            .iter()
            .any(|option| option.option_id == option_id)
        {
            log::debug!("Permission choice is not an offered option");
            return;
        }
        let Some(PermissionRequest {
            data: PermissionRequestData::Generic { respond_tx, .. },
            ..
        }) = self.take_permission_request(id, cx)
        else {
            return;
        };
        if respond_tx
            .send(acp_v2::RequestPermissionOutcome::Selected(
                acp_v2::SelectedPermissionOutcome::new(option_id),
            ))
            .is_err()
        {
            log::debug!("Permission request closed before the outcome was delivered");
        }
    }

    pub fn request_tool_call_authorization(
        &mut self,
        tool_call: acp_v1::ToolCallUpdate,
        options: PermissionOptions,
        kind: AuthorizationKind,
        cx: &mut Context<Self>,
    ) -> Result<Task<RequestPermissionOutcome>> {
        self.request_tool_call_authorization_with_id(tool_call, options, kind, cx)
            .map(|(_, task)| task)
    }

    pub fn request_tool_call_authorization_with_id(
        &mut self,
        tool_call: acp_v1::ToolCallUpdate,
        options: PermissionOptions,
        kind: AuthorizationKind,
        cx: &mut Context<Self>,
    ) -> Result<(PermissionRequestId, Task<RequestPermissionOutcome>)> {
        let tool_call_id = acp_v2::ToolCallId::new(tool_call.tool_call_id.0.clone());
        let current_status = self
            .tool_call(&tool_call_id)
            .and_then(|(_, tool_call)| tool_call.permission_status())
            .or_else(|| tool_call.fields.status.and_then(tool_status_from_v1));
        let current_status = ToolCallStatus::from_reported(current_status.as_ref())
            .unwrap_or(ToolCallStatus::Pending);

        self.upsert_tool_call_inner(tool_call, Some(current_status), cx)?;
        self.install_tool_call_authorization(tool_call_id, options, kind, cx)
    }

    pub fn request_tool_call_update_authorization(
        &mut self,
        tool_call: acp_v2::ToolCallUpdate,
        options: PermissionOptions,
        kind: AuthorizationKind,
        cx: &mut Context<Self>,
    ) -> Result<Task<RequestPermissionOutcome>> {
        self.request_tool_call_update_authorization_with_id(tool_call, options, kind, cx)
            .map(|(_, task)| task)
    }

    pub fn request_tool_call_update_authorization_with_id(
        &mut self,
        tool_call: acp_v2::ToolCallUpdate,
        options: PermissionOptions,
        kind: AuthorizationKind,
        cx: &mut Context<Self>,
    ) -> Result<(PermissionRequestId, Task<RequestPermissionOutcome>)> {
        let tool_call_id = tool_call.tool_call_id.clone();
        let current_status = self
            .tool_call(&tool_call_id)
            .and_then(|(_, call)| call.permission_status())
            .or_else(|| tool_call.status.value().cloned());
        let current_status = ToolCallStatus::from_reported(current_status.as_ref())
            .unwrap_or(ToolCallStatus::Pending);
        self.upsert_local_tool_call(tool_call, cx)?;
        let (_, call) = self
            .tool_call_mut(&tool_call_id)
            .context("tool call disappeared while requesting authorization")?;
        call.set_local_status(current_status);
        self.install_tool_call_authorization(tool_call_id, options, kind, cx)
    }

    fn install_tool_call_authorization(
        &mut self,
        tool_call_id: acp_v2::ToolCallId,
        options: PermissionOptions,
        kind: AuthorizationKind,
        cx: &mut Context<Self>,
    ) -> Result<(PermissionRequestId, Task<RequestPermissionOutcome>)> {
        let (tx, rx) = oneshot::channel();
        if let Some(id) = self
            .tool_call(&tool_call_id)
            .and_then(|(_, call)| call.authorization_id())
        {
            self.resolve_permission_request(id, RequestPermissionOutcome::Cancelled, cx);
        }
        let id = PermissionRequestId(Uuid::new_v4());
        let (_, call) = self
            .tool_call_mut(&tool_call_id)
            .context("tool call disappeared while requesting authorization")?;
        // A new explicit request is installed after applying its descriptive
        // fields, preserving the legacy request's captured continuation status.
        call.authorization = Some(id);
        self.permission_requests.insert(
            id,
            PermissionRequest {
                id,
                data: PermissionRequestData::LegacyTool {
                    tool_call_id,
                    options,
                    respond_tx: tx,
                    kind,
                },
            },
        );
        cx.emit(AcpThreadEvent::ToolAuthorizationRequested(id));

        Ok((
            id,
            cx.spawn(async move |_this, _cx| {
                rx.await.unwrap_or(RequestPermissionOutcome::Cancelled)
            }),
        ))
    }

    pub fn cancel_tool_call_authorization(
        &mut self,
        id: &acp_v2::ToolCallId,
        cx: &mut Context<Self>,
    ) {
        let Some(request_id) = self
            .tool_call(id)
            .and_then(|(_, call)| call.authorization_id())
        else {
            return;
        };
        self.cancel_permission_request(request_id, cx);
    }

    pub fn cancel_permission_request(&mut self, id: PermissionRequestId, cx: &mut Context<Self>) {
        self.cancel_permission_request_with_outcome(id, RequestPermissionOutcome::Cancelled, cx);
    }

    pub(super) fn cancel_permission_request_with_outcome(
        &mut self,
        id: PermissionRequestId,
        outcome: RequestPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.permission_requests.get(&id) else {
            return;
        };
        if let Some(tool_call_id) = request.legacy_tool_call_id().cloned()
            && let Some((_, call)) = self.tool_call_mut(&tool_call_id)
            && call.authorization_id() == Some(id)
        {
            call.set_local_status(ToolCallStatus::Canceled);
        }
        self.resolve_permission_request(id, outcome, cx);
    }

    pub fn authorize_tool_call(
        &mut self,
        id: acp_v2::ToolCallId,
        outcome: SelectedPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(request_id) = self
            .tool_call(&id)
            .and_then(|(_, call)| call.authorization_id())
        else {
            return;
        };
        self.authorize_permission_request(request_id, outcome, cx);
    }

    pub fn authorize_permission_request(
        &mut self,
        id: PermissionRequestId,
        mut outcome: SelectedPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(PermissionRequest {
            data:
                PermissionRequestData::LegacyTool {
                    options,
                    tool_call_id,
                    kind,
                    ..
                },
            ..
        }) = self.permission_requests.get(&id)
        else {
            return;
        };
        let Some(option) = options.option_for_id(&outcome.option_id) else {
            log::debug!("Permission choice is not an offered option");
            return;
        };
        outcome.option_kind = option.kind.clone();
        let tool_call_id = tool_call_id.clone();
        let kind = *kind;
        let Some((_, call)) = self.tool_call_mut(&tool_call_id) else {
            return;
        };
        if call.authorization_id() != Some(id) {
            return;
        }

        let new_status = match kind {
            AuthorizationKind::ActionChoice => ToolCallStatus::InProgress,
            AuthorizationKind::PermissionGrant => {
                let current_status = call.permission_status().unwrap_or_default();
                match outcome.option_kind {
                    acp_v2::PermissionOptionKind::RejectOnce
                    | acp_v2::PermissionOptionKind::RejectAlways => ToolCallStatus::Rejected,
                    acp_v2::PermissionOptionKind::AllowOnce
                    | acp_v2::PermissionOptionKind::AllowAlways => {
                        ToolCallStatus::status_after_permission_grant(current_status)
                    }
                    _ => {
                        log::warn!(
                            "Cannot authorize a tool with an unknown permission option kind"
                        );
                        return;
                    }
                }
            }
        };
        call.set_local_status(new_status);
        self.resolve_permission_request(id, RequestPermissionOutcome::Selected(outcome), cx);
    }

    pub(super) fn resolve_permission_request(
        &mut self,
        id: PermissionRequestId,
        outcome: RequestPermissionOutcome,
        cx: &mut Context<Self>,
    ) {
        let Some(request) = self.take_permission_request(id, cx) else {
            return;
        };
        let delivered = match request.data {
            PermissionRequestData::LegacyTool { respond_tx, .. } => {
                respond_tx.send(outcome).is_ok()
            }
            PermissionRequestData::Generic { respond_tx, .. } => respond_tx
                .send(acp_v2::RequestPermissionOutcome::Cancelled(
                    Default::default(),
                ))
                .is_ok(),
        };
        if !delivered {
            log::debug!("Permission request closed before the outcome was delivered");
        }
    }

    fn take_permission_request(
        &mut self,
        id: PermissionRequestId,
        cx: &mut Context<Self>,
    ) -> Option<PermissionRequest> {
        let request = self.permission_requests.shift_remove(&id)?;
        if let Some(tool_call_id) = request.legacy_tool_call_id()
            && let Some((index, call)) = self.tool_call_mut(tool_call_id)
            && call.authorization_id() == Some(id)
        {
            call.authorization = None;
            cx.emit(AcpThreadEvent::EntryUpdated(index));
        }
        cx.emit(AcpThreadEvent::ToolAuthorizationReceived(id));
        Some(request)
    }

    pub(super) fn cancel_generic_permission_requests(&mut self, cx: &mut Context<Self>) {
        let ids = self
            .permission_requests
            .values()
            .filter(|request| request.generic_request().is_some())
            .map(|request| request.id)
            .collect::<Vec<_>>();
        for id in ids {
            self.cancel_permission_request(id, cx);
        }
    }
}
