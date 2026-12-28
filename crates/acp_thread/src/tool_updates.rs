use super::{
    ContentBlock, Diff, MetadataUpdate, PreparedToolCallContent, ResolvedLocation, Terminal,
    ToolCall, ToolCallContent, ToolCallLocation, ToolCallOrigin, ToolCallPatch, ToolCallText,
    ToolMetadataPatch, ToolTerminalResolver, raw_output_text,
    sandbox_authorization_details_from_meta, sandbox_fallback_authorization_details_from_meta,
    sandbox_not_applied_from_meta, subagent_session_info_from_meta, tool_name_from_meta,
    update_markdown_in_place,
};
use agent_client_protocol::schema::MaybeUndefined;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{AppContext, AsyncApp, Entity, SharedString, Task, WeakEntity};
use language::{Anchor, LanguageRegistry, Point};
use markdown::Markdown;
use project::Project;
use std::sync::Arc;
use text::Bias;
use ui::App;
use util::ResultExt;
use util::markdown::MarkdownEscaped;

impl ToolCall {
    pub(super) fn apply_patch(
        &mut self,
        patch: ToolCallPatch,
        language_registry: Arc<LanguageRegistry>,
        terminals: ToolTerminalResolver<'_>,
        cx: &mut App,
    ) -> Result<()> {
        let legacy_terminal_labels = matches!(&patch.meta, ToolMetadataPatch::Legacy(_));
        let ToolCallPatch {
            kind,
            status,
            title,
            name,
            content,
            locations,
            raw_input,
            raw_output,
            capabilities,
            meta,
        } = patch;
        if let Some(capabilities) = capabilities.as_opt_ref() {
            self.advertises_cancel =
                capabilities.is_some_and(|capabilities| capabilities.cancel.is_some());
        }
        let output_changed = !content.is_undefined() || !raw_output.is_undefined();
        // Completion remains authoritative even when output cannot be displayed;
        // otherwise a finished tool could leave its permission request waiting.
        self.apply_reported_status(status);
        // Prepare all content before changing presentation fields or shared
        // display entities; cloning their handles would not isolate mutations.
        let content = match content {
            MaybeUndefined::Undefined => None,
            MaybeUndefined::Null => Some(Vec::new()),
            MaybeUndefined::Value(content) => Some(content.prepare(self.origin, terminals, cx)?),
        };
        let was_plain_text = self.origin.plain_label(self.effective_title(), self.kind());
        let mut label_changed = !title.is_undefined() || !kind.is_undefined();
        if !kind.is_undefined() {
            self.reported_kind = kind.take();
        }
        let name_changed = !name.is_undefined();
        if name_changed {
            self.name = name.take().map(SharedString::from);
        }
        let old_tool_name = self.tool_name.clone();
        match meta {
            ToolMetadataPatch::Legacy(meta) => {
                if name_changed {
                    self.tool_name = self.name.clone();
                } else if self.tool_name.is_none() {
                    self.tool_name = tool_name_from_meta(&meta);
                }
                // Legacy extension hints are sticky; omitted or malformed hints
                // have never cleared values received in an earlier v1 update.
                if let Some(value) = subagent_session_info_from_meta(&meta) {
                    self.subagent_session_info = Some(value);
                }
                if let Some(value) = sandbox_authorization_details_from_meta(&meta) {
                    self.sandbox_authorization_details = Some(value);
                }
                if let Some(value) = sandbox_fallback_authorization_details_from_meta(&meta) {
                    self.sandbox_fallback_authorization_details = Some(value);
                }
                if let Some(value) = sandbox_not_applied_from_meta(&meta) {
                    self.sandbox_not_applied = Some(value);
                }
                if meta.is_some() {
                    self.meta = meta;
                }
            }
            ToolMetadataPatch::Protocol(meta) => {
                let cleared = matches!(&meta, MaybeUndefined::Null);
                let meta_changed = MetadataUpdate::V2(meta).apply(&mut self.meta) || cleared;
                if meta_changed {
                    self.subagent_session_info = subagent_session_info_from_meta(&self.meta);
                    self.sandbox_authorization_details =
                        sandbox_authorization_details_from_meta(&self.meta);
                    self.sandbox_fallback_authorization_details =
                        sandbox_fallback_authorization_details_from_meta(&self.meta);
                    self.sandbox_not_applied = sandbox_not_applied_from_meta(&self.meta);
                }
                if name_changed || meta_changed {
                    self.tool_name = self
                        .name
                        .clone()
                        .or_else(|| tool_name_from_meta(&self.meta));
                }
            }
        }
        label_changed |= self.tool_name != old_tool_name;

        if !title.is_undefined() {
            self.title = title.take().map(SharedString::from);
            if self.kind() == &acp_v2::ToolKind::Execute
                && let Some(title) = self.effective_title()
            {
                // A missing tool title must not overwrite an actual terminal command.
                for terminal in self.terminals() {
                    if legacy_terminal_labels || terminal.read(cx).is_process_backed() {
                        terminal.update(cx, |terminal, cx| {
                            terminal.update_command_label(title, cx);
                        });
                    }
                }
            }
        }
        if label_changed {
            let is_plain_text = self.origin.plain_label(self.effective_title(), self.kind());
            if was_plain_text != is_plain_text {
                self.label = Self::new_label(
                    self.origin,
                    self.effective_title(),
                    self.tool_name.as_ref(),
                    self.kind(),
                    language_registry.clone(),
                    cx,
                );
            } else {
                let text = Self::label_text(
                    self.origin,
                    self.effective_title(),
                    self.tool_name.as_ref(),
                    self.kind(),
                );
                if self.label.read(cx).source() != &text {
                    self.label.update(cx, |label, cx| label.replace(text, cx));
                }
            }
        }

        if let Some(content) = content {
            let new_content_len = content.len();
            let mut content = content.into_iter();

            for (old, new) in self.structured_content.iter_mut().zip(content.by_ref()) {
                old.update_from_prepared(new, &language_registry, cx);
            }
            for new in content {
                self.structured_content.push(ToolCallContent::from_prepared(
                    new,
                    &language_registry,
                    cx,
                ));
            }
            self.structured_content.truncate(new_content_len);
        }

        if !locations.is_undefined() {
            let locations = locations.take().unwrap_or_default();
            if self.locations != locations {
                self.locations = locations;
                self.resolved_locations.clear();
            }
        }

        if !raw_input.is_undefined() {
            let raw_input = raw_input.take();
            if self.raw_input != raw_input {
                match (
                    self.raw_input_markdown.as_ref(),
                    raw_input.as_ref().and_then(raw_output_text),
                ) {
                    (Some(markdown), Some(text)) => update_markdown_in_place(markdown, &text, cx),
                    (_, Some(text)) => {
                        self.raw_input_markdown = Some(cx.new(|cx| {
                            Markdown::new_deferred(text, Some(language_registry.clone()), cx)
                        }));
                    }
                    (_, None) => self.raw_input_markdown = None,
                }
                self.raw_input = raw_input;
            }
        }

        if !raw_output.is_undefined() {
            self.raw_output = raw_output.take();
        }
        if output_changed {
            self.update_raw_output_content(&language_registry, cx);
        }
        Ok(())
    }

    pub(super) fn append_content(
        &mut self,
        content: PreparedToolCallContent,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        match (self.structured_content.last_mut(), content) {
            (
                Some(ToolCallContent::Text {
                    markdown,
                    fragments,
                }),
                PreparedToolCallContent::Text(more),
            ) => {
                markdown.update(cx, |markdown, cx| {
                    markdown.append(&ToolCallText::join(&more), cx)
                });
                fragments.extend(more);
            }
            (_, content) => self.structured_content.push(ToolCallContent::from_prepared(
                content,
                language_registry,
                cx,
            )),
        }
        self.update_raw_output_content(language_registry, cx);
    }

    pub(super) fn update_raw_output_content(
        &mut self,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        if !self.structured_content.is_empty() {
            self.raw_output_content = None;
            return;
        }
        let Some(text) = self.raw_output.as_ref().and_then(raw_output_text) else {
            self.raw_output_content = None;
            return;
        };
        if let Some(markdown) = self
            .raw_output_content
            .as_deref()
            .and_then(ToolCallContent::markdown)
        {
            update_markdown_in_place(markdown, &text, cx);
        } else {
            let markdown =
                cx.new(|cx| Markdown::new_deferred(text, Some(language_registry.clone()), cx));
            self.raw_output_content = Some(Box::new(ToolCallContent::ContentBlock {
                block: ContentBlock::from_markdown(markdown),
                meta: None,
            }));
        }
    }

    pub fn content(&self) -> &[ToolCallContent] {
        if self.structured_content.is_empty() {
            self.raw_output_content
                .as_deref()
                .map(std::slice::from_ref)
                .unwrap_or_default()
        } else {
            &self.structured_content
        }
    }

    fn apply_reported_status(&mut self, status: MaybeUndefined<acp_v2::ToolCallStatus>) {
        match status {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => {
                // Clearing reported information does not resolve a local request
                // or undo a user's local decision.
                self.reported_status = None;
            }
            MaybeUndefined::Value(status) => {
                if matches!(
                    status,
                    acp_v2::ToolCallStatus::Completed
                        | acp_v2::ToolCallStatus::Failed
                        | acp_v2::ToolCallStatus::Cancelled
                ) {
                    self.authorization = None;
                }
                self.reported_status = Some(status);
                self.local_status = None;
            }
        }
    }

    pub fn diffs(&self) -> impl Iterator<Item = &Entity<Diff>> {
        self.structured_content
            .iter()
            .filter_map(|content| match content {
                ToolCallContent::Diff(diff) | ToolCallContent::LegacyDiff { diff, .. } => {
                    Some(diff)
                }
                _ => None,
            })
    }

    pub fn terminals(&self) -> impl Iterator<Item = &Entity<Terminal>> {
        self.structured_content
            .iter()
            .filter_map(|content| match content {
                ToolCallContent::Terminal { terminal, .. } => Some(terminal),
                _ => None,
            })
    }

    pub fn is_subagent(&self) -> bool {
        self.tool_name.as_ref().is_some_and(|s| s == "spawn_agent")
            || self.subagent_session_info.is_some()
    }

    pub fn to_markdown(&self, cx: &App) -> String {
        let label = self.label.read(cx).source();
        let label = if self.origin == ToolCallOrigin::AcpV2 || self.effective_title().is_none() {
            MarkdownEscaped(label).to_string()
        } else {
            label.to_string()
        };
        let mut markdown = format!("**Tool Call: {}**\nStatus: {}\n\n", label, self.status());
        for content in self.content() {
            markdown.push_str(content.to_markdown(cx).as_str());
            markdown.push_str("\n\n");
        }
        markdown
    }

    async fn resolve_location(
        location: ToolCallLocation,
        project: WeakEntity<Project>,
        cx: &mut AsyncApp,
    ) -> Option<ResolvedLocation> {
        let buffer = project
            .update(cx, |project, cx| {
                if let Some(path) = project.project_path_for_absolute_path(&location.path, cx) {
                    Some(project.open_buffer(path, cx))
                } else if project.path_style(cx).is_absolute(&location.path) {
                    Some(project.open_local_buffer(&location.path, cx))
                } else {
                    None
                }
            })
            .ok()??;
        let buffer = buffer.await.log_err()?;
        let position = buffer.update(cx, |buffer, _| {
            let snapshot = buffer.snapshot();
            if let Some(line) = location.line {
                let row = line.saturating_sub(1);
                let column = snapshot.indent_size_for_line(row).len;
                let point = snapshot.clip_point(Point::new(row, column), Bias::Left);
                snapshot.anchor_before(point)
            } else {
                Anchor::min_for_buffer(snapshot.remote_id())
            }
        });

        Some(ResolvedLocation { buffer, position })
    }

    pub(super) fn resolve_locations(
        &self,
        project: Entity<Project>,
        cx: &mut App,
    ) -> Task<Vec<Option<ResolvedLocation>>> {
        let locations = self.locations.clone();
        project.update(cx, |_, cx| {
            cx.spawn(async move |project, cx| {
                let mut new_locations = Vec::new();
                for location in locations {
                    new_locations.push(Self::resolve_location(location, project.clone(), cx).await);
                }
                new_locations
            })
        })
    }
}
