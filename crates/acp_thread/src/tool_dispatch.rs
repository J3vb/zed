use super::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, PreparedToolCallContent, RequestPermissionOutcome,
    ToolCall, ToolCallContent, ToolCallOrigin, ToolCallPatch, ToolCallStatus, ToolCallUpdate,
    ToolTerminalResolver, tool_status_from_v1,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::Context;

impl AcpThread {
    pub fn update_tool_call(
        &mut self,
        update: impl Into<ToolCallUpdate>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        match update.into() {
            ToolCallUpdate::V1(update) => {
                let id = acp_v2::ToolCallId::new(update.tool_call_id.0);
                let Some(index) = self.tool_call_index_for_update(&id, cx)? else {
                    return Ok(());
                };
                let languages = self.project.read(cx).languages().clone();
                let Some(AgentThreadEntry::ToolCall(call)) = self.entries.get_mut(index) else {
                    anyhow::bail!("Tool call entry disappeared while updating");
                };
                let patch = ToolCallPatch::legacy(update.fields, update.meta);
                let location_updated = !patch.locations.is_undefined();
                let authorization_id = call.authorization_id();
                let result = call.apply_patch(
                    patch,
                    languages,
                    ToolTerminalResolver::registered(&self.terminals),
                    cx,
                );
                let detached_id =
                    authorization_id.filter(|id| call.authorization_id() != Some(*id));
                if let Some(id) = detached_id {
                    self.resolve_permission_request(id, RequestPermissionOutcome::Cancelled, cx);
                }
                if let Err(error) = result {
                    cx.emit(AcpThreadEvent::EntryUpdated(index));
                    return Err(error);
                }
                if location_updated {
                    self.resolve_locations(id, cx);
                }
                cx.emit(AcpThreadEvent::EntryUpdated(index));
                Ok(())
            }
            ToolCallUpdate::V2(update) => self.upsert_local_tool_call(update, cx),
            ToolCallUpdate::UpdateDiff(update) => {
                self.update_tool_call_content(update.id, ToolCallContent::Diff(update.diff), cx)
            }
            ToolCallUpdate::UpdateTerminal(update) => self.update_tool_call_content(
                update.id,
                ToolCallContent::Terminal {
                    terminal: update.terminal,
                    meta: None,
                },
                cx,
            ),
        }
    }

    fn tool_call_index_for_update(
        &mut self,
        id: &acp_v2::ToolCallId,
        cx: &mut Context<Self>,
    ) -> Result<Option<usize>> {
        if let Some(index) = self.index_for_tool_call(id) {
            return Ok(Some(index));
        }
        let languages = self.project.read(cx).languages().clone();
        let failed_tool_call = ToolCall::from_acp(
            acp_v1::ToolCall::new(acp_v1::ToolCallId::new(id.0.clone()), "Tool call not found")
                .kind(acp_v1::ToolKind::Fetch)
                .status(acp_v1::ToolCallStatus::Failed)
                .content(vec!["Tool call not found".into()]),
            Some(ToolCallStatus::Failed),
            languages,
            &self.terminals,
            cx,
        )?;
        self.push_entry(AgentThreadEntry::ToolCall(failed_tool_call), cx);
        Ok(None)
    }

    fn update_tool_call_content(
        &mut self,
        id: acp_v2::ToolCallId,
        content: ToolCallContent,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(index) = self.tool_call_index_for_update(&id, cx)? else {
            return Ok(());
        };
        let languages = self.project.read(cx).languages().clone();
        let Some(AgentThreadEntry::ToolCall(call)) = self.entries.get_mut(index) else {
            anyhow::bail!("Tool call entry disappeared while updating content");
        };
        call.structured_content.clear();
        call.structured_content.push(content);
        call.update_raw_output_content(&languages, cx);
        cx.emit(AcpThreadEvent::EntryUpdated(index));
        Ok(())
    }

    /// Updates a tool call if id matches an existing entry, otherwise inserts a new one.
    pub fn upsert_tool_call(
        &mut self,
        tool_call: acp_v1::ToolCall,
        cx: &mut Context<Self>,
    ) -> Result<(), acp_v1::Error> {
        let status = ToolCallStatus::from_reported(tool_status_from_v1(tool_call.status).as_ref());
        if let Some(status) = status {
            self.report_tool_call_completed(status);
        }
        self.upsert_tool_call_inner(tool_call.into(), status, cx)
    }

    fn report_tool_call_completed(&self, status: ToolCallStatus) {
        let agent_telemetry_id = self.connection().telemetry_id();
        let session = self.session_id();
        let parent_session_id = self.parent_session_id();
        if let ToolCallStatus::Completed | ToolCallStatus::Failed = status {
            let status = if matches!(status, ToolCallStatus::Completed) {
                "completed"
            } else {
                "failed"
            };
            telemetry::event!(
                "Agent Tool Call Completed",
                agent_telemetry_id,
                session,
                parent_session_id,
                status
            );
        }
    }

    pub(super) fn upsert_tool_call_inner(
        &mut self,
        update: acp_v1::ToolCallUpdate,
        status: Option<ToolCallStatus>,
        cx: &mut Context<Self>,
    ) -> Result<(), acp_v1::Error> {
        let id = acp_v2::ToolCallId::new(update.tool_call_id.0.clone());
        let update = if self.index_for_tool_call(&id).is_none() {
            acp_v1::ToolCallUpdate::from(acp_v1::ToolCall::try_from(update)?)
        } else {
            update
        };
        self.upsert_legacy_behavior_tool_call(
            id,
            ToolCallPatch::legacy(update.fields, update.meta),
            status,
            cx,
        )
        .map_err(Into::into)
    }

    fn upsert_legacy_behavior_tool_call(
        &mut self,
        id: acp_v2::ToolCallId,
        patch: ToolCallPatch,
        status: Option<ToolCallStatus>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let language_registry = self.project.read(cx).languages().clone();
        if let Some(ix) = self.index_for_tool_call(&id) {
            let AgentThreadEntry::ToolCall(call) = &mut self.entries[ix] else {
                unreachable!()
            };

            let authorization_id = call.authorization_id();
            let result = call.apply_patch(
                patch,
                language_registry,
                ToolTerminalResolver::registered(&self.terminals),
                cx,
            );
            let detached_id = authorization_id.filter(|id| call.authorization_id() != Some(*id));
            if result.is_ok()
                && let Some(status) = status
            {
                call.set_legacy_status(status);
            }
            if let Some(id) = detached_id {
                self.resolve_permission_request(id, RequestPermissionOutcome::Cancelled, cx);
            }
            if let Err(error) = result {
                cx.emit(AcpThreadEvent::EntryUpdated(ix));
                return Err(error);
            }

            cx.emit(AcpThreadEvent::EntryUpdated(ix));
        } else {
            anyhow::ensure!(
                patch.title.value().is_some(),
                "title is required for a tool call"
            );
            let mut call = ToolCall::from_patch(
                id.clone(),
                patch,
                ToolCallOrigin::AcpV1,
                language_registry,
                ToolTerminalResolver::registered(&self.terminals),
                cx,
            )?;
            if let Some(status) = status {
                call.set_legacy_status(status);
            }
            self.push_entry(AgentThreadEntry::ToolCall(call), cx);
        };

        self.resolve_locations(id, cx);
        Ok(())
    }

    /// Wire updates may create agent-reported display terminals.
    pub fn upsert_wire_tool_call(
        &mut self,
        update: acp_v2::ToolCallUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if let Some(content) = update.content.value() {
            for content in content {
                self.ensure_tool_content_terminal(content, cx);
            }
        }
        let id = update.tool_call_id.clone();
        let patch = ToolCallPatch::protocol(update);
        self.upsert_tool_call_patch(id, patch, ToolCallOrigin::AcpV2, cx)
    }

    /// In-process updates may reference registered client-managed terminals, but
    /// must not create or take ownership of agent-reported display terminals.
    pub fn upsert_local_tool_call(
        &mut self,
        update: acp_v2::ToolCallUpdate,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let id = update.tool_call_id.clone();
        let patch = ToolCallPatch::protocol(update);
        self.upsert_tool_call_patch(id, patch, ToolCallOrigin::Native, cx)
    }

    fn upsert_tool_call_patch(
        &mut self,
        id: acp_v2::ToolCallId,
        patch: ToolCallPatch,
        origin: ToolCallOrigin,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let locations_changed = !patch.locations.is_undefined();
        if let Some(status) = ToolCallStatus::from_reported(patch.status.value()) {
            self.report_tool_call_completed(status);
        }
        let languages = self.project.read(cx).languages().clone();
        let terminals = ToolTerminalResolver {
            terminals: &self.terminals,
            client_managed_only: origin == ToolCallOrigin::Native,
        };
        if let Some(index) = self.index_for_tool_call(&id) {
            let AgentThreadEntry::ToolCall(call) = &mut self.entries[index] else {
                unreachable!()
            };
            let authorization_id = call.authorization_id();
            let result = call.apply_patch(patch, languages, terminals, cx);
            let detached_id = authorization_id.filter(|id| call.authorization_id() != Some(*id));
            if let Some(id) = detached_id {
                self.resolve_permission_request(id, RequestPermissionOutcome::Cancelled, cx);
            }
            cx.emit(AcpThreadEvent::EntryUpdated(index));
            result?;
        } else {
            let call = ToolCall::from_patch(id.clone(), patch, origin, languages, terminals, cx)?;
            self.push_entry(AgentThreadEntry::ToolCall(call), cx);
        }
        if locations_changed {
            self.resolve_locations(id, cx);
        }
        Ok(())
    }

    pub fn append_tool_call_content_chunk(
        &mut self,
        chunk: acp_v2::ToolCallContentChunk,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        // Delivery metadata is not retained as history or promoted into aggregate
        // tool/content metadata, matching the message-chunk boundary.
        let acp_v2::ToolCallContentChunk {
            tool_call_id,
            content,
            ..
        } = chunk;
        self.ensure_tool_content_terminal(&content, cx);
        let content = PreparedToolCallContent::from_v2(
            content,
            ToolCallOrigin::AcpV2,
            ToolTerminalResolver::registered(&self.terminals),
            cx,
        )?;
        let language_registry = self.project.read(cx).languages().clone();
        let id = tool_call_id;

        if let Some((index, call)) = self.tool_call_mut(&id) {
            call.append_content(content, &language_registry, cx);
            cx.emit(AcpThreadEvent::EntryUpdated(index));
        } else {
            let mut call = ToolCall::from_patch(
                id.clone(),
                ToolCallPatch::protocol(acp_v2::ToolCallUpdate::new(id)),
                ToolCallOrigin::AcpV2,
                language_registry.clone(),
                ToolTerminalResolver::registered(&self.terminals),
                cx,
            )?;
            call.append_content(content, &language_registry, cx);
            self.push_entry(AgentThreadEntry::ToolCall(call), cx);
        }
        Ok(())
    }
}
