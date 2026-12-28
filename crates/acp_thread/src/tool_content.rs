use super::{
    ContentBlock, Diff, DiffPatch, Terminal, ToolCallOrigin, ToolTerminalResolver, content,
    diff_change_label,
};
use agent_client_protocol::v1::schema as acp_v1;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use gpui::{AppContext, Entity};
use itertools::Itertools;
use language::LanguageRegistry;
use markdown::Markdown;
use serde_json::to_string_pretty;
use std::sync::Arc;
use ui::App;
use util::markdown::MarkdownCodeBlock;

#[derive(Debug)]
pub enum ToolCallContent {
    /// Adjacent ACP text items form a single Markdown document, but each item's
    /// annotations and metadata still belong to that item.
    Text {
        fragments: Vec<ToolCallText>,
        markdown: Entity<Markdown>,
    },
    ContentBlock {
        block: ContentBlock,
        meta: Option<acp_v2::Meta>,
    },
    Diff(Entity<Diff>),
    LegacyDiff {
        source: acp_v1::Diff,
        diff: Entity<Diff>,
    },
    Terminal {
        terminal: Entity<Terminal>,
        meta: Option<acp_v2::Meta>,
    },
    DiffPatch {
        source: acp_v2::Diff,
        render: DiffPatch,
    },
    SessionReference(acp_v2::SessionReference),
    Other {
        source: acp_v2::ToolCallContent,
        markdown: Entity<Markdown>,
    },
}

#[derive(Debug)]
pub struct ToolCallText {
    pub content: acp_v2::TextContent,
    pub meta: Option<acp_v2::Meta>,
}

impl ToolCallText {
    pub(super) fn join(fragments: &[Self]) -> String {
        fragments
            .iter()
            .map(|fragment| fragment.content.text.as_str())
            .collect()
    }
}

pub(super) enum PreparedToolCallContent {
    Text(Vec<ToolCallText>),
    ContentBlock(acp_v2::Content),
    LegacyDiff(acp_v1::Diff),
    Terminal {
        terminal: Entity<Terminal>,
        meta: Option<acp_v2::Meta>,
    },
    DiffPatch(acp_v2::Diff),
    SessionReference(acp_v2::SessionReference),
    Other(acp_v2::ToolCallContent),
}

impl PreparedToolCallContent {
    pub(super) fn prepare(
        content: Vec<acp_v1::ToolCallContent>,
        terminals: ToolTerminalResolver<'_>,
        cx: &App,
    ) -> Result<Vec<Self>> {
        let mut prepared = Vec::with_capacity(content.len());
        for content in content {
            let content = match content {
                acp_v1::ToolCallContent::Content(acp_v1::Content { content, meta, .. }) => {
                    Self::ContentBlock(acp_v2::Content::new(content::from_v1(content)?).meta(meta))
                }
                acp_v1::ToolCallContent::Diff(diff) => Self::LegacyDiff(diff),
                acp_v1::ToolCallContent::Terminal(acp_v1::Terminal {
                    terminal_id, meta, ..
                }) => Self::Terminal {
                    terminal: terminals.resolve(&acp_v2::TerminalId::new(terminal_id.0), cx)?,
                    meta,
                },
                acp_v1::ToolCallContent::Session(acp_v1::SessionReference {
                    session_id,
                    meta,
                    ..
                }) => {
                    Self::SessionReference(acp_v2::SessionReference::new(session_id.0).meta(meta))
                }
                _ => continue,
            };
            prepared.push(content);
        }
        Ok(prepared)
    }

    pub(super) fn prepare_v2(
        content: Vec<acp_v2::ToolCallContent>,
        origin: ToolCallOrigin,
        terminals: ToolTerminalResolver<'_>,
        cx: &App,
    ) -> Result<Vec<Self>> {
        let mut prepared = Vec::new();
        for item in content {
            match (
                prepared.last_mut(),
                Self::from_v2(item, origin, terminals, cx)?,
            ) {
                (Some(Self::Text(fragments)), Self::Text(more)) => fragments.extend(more),
                (_, item) => prepared.push(item),
            }
        }
        Ok(prepared)
    }

    pub(super) fn from_v2(
        content: acp_v2::ToolCallContent,
        origin: ToolCallOrigin,
        terminals: ToolTerminalResolver<'_>,
        cx: &App,
    ) -> Result<Self> {
        match content {
            acp_v2::ToolCallContent::Content(content) => Ok(match *content {
                acp_v2::Content {
                    content: acp_v2::ContentBlock::Text(content),
                    meta,
                    ..
                } if origin == ToolCallOrigin::AcpV2 => {
                    Self::Text(vec![ToolCallText { content, meta }])
                }
                content => Self::ContentBlock(content),
            }),
            acp_v2::ToolCallContent::Diff(diff) => Ok(Self::DiffPatch(*diff)),
            acp_v2::ToolCallContent::Terminal(terminal) => Ok(Self::Terminal {
                terminal: terminals.resolve(&terminal.terminal_id, cx)?,
                meta: terminal.meta,
            }),
            acp_v2::ToolCallContent::Session(reference) => Ok(Self::SessionReference(reference)),
            other => Ok(Self::Other(other)),
        }
    }
}

impl ToolCallContent {
    pub(super) fn patch_preview(diff: &acp_v2::Diff) -> String {
        match diff.patch.as_ref() {
            Some(patch) => MarkdownCodeBlock {
                tag: if patch.format == acp_v2::DiffPatchFormat::GitPatch {
                    "diff"
                } else {
                    ""
                },
                text: &patch.text,
            }
            .to_string(),
            None => "Diff patch preview unavailable.".to_string(),
        }
    }

    pub(super) fn from_prepared(
        content: PreparedToolCallContent,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Self {
        match content {
            PreparedToolCallContent::Text(fragments) => Self::Text {
                markdown: ContentBlock::create_markdown(
                    ToolCallText::join(&fragments),
                    language_registry,
                    cx,
                ),
                fragments,
            },
            PreparedToolCallContent::ContentBlock(content) => Self::ContentBlock {
                block: ContentBlock::new_tool_content(content.content, language_registry, cx),
                meta: content.meta,
            },
            PreparedToolCallContent::LegacyDiff(source) => {
                let diff = cx.new(|_| {
                    Diff::finalized(
                        source.path.to_string_lossy().into_owned(),
                        source.old_text.clone(),
                        source.new_text.clone(),
                        language_registry.clone(),
                    )
                });
                Self::LegacyDiff { source, diff }
            }
            PreparedToolCallContent::Terminal { terminal, meta } => {
                Self::Terminal { terminal, meta }
            }
            PreparedToolCallContent::DiffPatch(source) => Self::DiffPatch {
                render: DiffPatch::new(&source, language_registry, cx),
                source,
            },
            PreparedToolCallContent::SessionReference(reference) => {
                Self::SessionReference(reference)
            }
            PreparedToolCallContent::Other(source) => Self::Other {
                source,
                markdown: ContentBlock::create_markdown(
                    "Unsupported tool call content.".into(),
                    language_registry,
                    cx,
                ),
            },
        }
    }

    pub(super) fn update_from_prepared(
        &mut self,
        new: PreparedToolCallContent,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        match (&mut *self, new) {
            (
                Self::Text {
                    fragments,
                    markdown,
                },
                PreparedToolCallContent::Text(new),
            ) => {
                update_markdown_in_place(markdown, &ToolCallText::join(&new), cx);
                *fragments = new;
            }
            (
                Self::ContentBlock { block, meta },
                PreparedToolCallContent::ContentBlock(content),
            ) => {
                block.update_tool_content(content.content, language_registry, cx);
                *meta = content.meta;
            }
            (Self::LegacyDiff { source, .. }, PreparedToolCallContent::LegacyDiff(new_source))
                if source.path == new_source.path
                    && source.old_text == new_source.old_text
                    && source.new_text == new_source.new_text =>
            {
                *source = new_source;
            }
            (
                Self::Terminal { terminal, meta },
                PreparedToolCallContent::Terminal {
                    terminal: new_terminal,
                    meta: new_meta,
                },
            ) if *terminal == new_terminal => *meta = new_meta,
            (
                Self::DiffPatch { source, render },
                PreparedToolCallContent::DiffPatch(new_source),
            ) => {
                if source.patch != new_source.patch
                    || source.changes.len() != new_source.changes.len()
                    || source
                        .changes
                        .iter()
                        .zip(&new_source.changes)
                        .any(|(old, new)| {
                            old.operation != new.operation || old.file_type != new.file_type
                        })
                {
                    *render = DiffPatch::new(&new_source, language_registry, cx);
                }
                *source = new_source;
            }
            (
                Self::SessionReference(reference),
                PreparedToolCallContent::SessionReference(new_reference),
            ) => *reference = new_reference,
            (Self::Other { source, .. }, PreparedToolCallContent::Other(new_source)) => {
                *source = new_source;
            }
            (_, new) => *self = Self::from_prepared(new, language_registry, cx),
        }
    }

    pub fn to_markdown(&self, cx: &App) -> String {
        match self {
            Self::Text { markdown, .. } => markdown.read(cx).source().to_string(),
            Self::ContentBlock { block, .. } => block.to_markdown(cx).to_owned(),
            Self::Diff(diff) | Self::LegacyDiff { diff, .. } => diff.read(cx).to_markdown(cx),
            Self::Terminal { terminal, .. } => terminal.read(cx).to_markdown(cx),
            Self::DiffPatch { source, .. } => format!(
                "{}\n\n{}",
                source.changes.iter().map(diff_change_label).join("\n"),
                Self::patch_preview(source)
            ),
            Self::SessionReference(reference) => format!("Session {}", reference.session_id),
            Self::Other { markdown, .. } => markdown.read(cx).source().to_string(),
        }
    }

    pub fn markdown(&self) -> Option<&Entity<Markdown>> {
        match self {
            Self::Text { markdown, .. } => Some(markdown),
            Self::ContentBlock { block, .. } => block.markdown(),
            Self::DiffPatch { render, .. } => render.fallback.as_ref(),
            Self::Other { markdown, .. } => Some(markdown),
            Self::Diff(_)
            | Self::LegacyDiff { .. }
            | Self::Terminal { .. }
            | Self::SessionReference(_) => None,
        }
    }

    pub fn text_content<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        match self {
            Self::Text { markdown, .. } => Some(markdown.read(cx).source()),
            Self::ContentBlock { block, .. } => block.text_content(cx),
            _ => None,
        }
    }

    pub fn image(&self) -> Option<(&Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        match self {
            Self::ContentBlock { block, .. } => block.image(),
            _ => None,
        }
    }
}

#[derive(Debug, PartialEq)]
pub enum ToolCallUpdate {
    V2(acp_v2::ToolCallUpdate),
    V1(acp_v1::ToolCallUpdate),
    UpdateDiff(ToolCallUpdateDiff),
    UpdateTerminal(ToolCallUpdateTerminal),
}

impl From<acp_v2::ToolCallUpdate> for ToolCallUpdate {
    fn from(update: acp_v2::ToolCallUpdate) -> Self {
        Self::V2(update)
    }
}

impl From<acp_v1::ToolCallUpdate> for ToolCallUpdate {
    fn from(update: acp_v1::ToolCallUpdate) -> Self {
        Self::V1(update)
    }
}

impl From<ToolCallUpdateDiff> for ToolCallUpdate {
    fn from(diff: ToolCallUpdateDiff) -> Self {
        Self::UpdateDiff(diff)
    }
}

#[derive(Debug, PartialEq)]
pub struct ToolCallUpdateDiff {
    pub id: acp_v2::ToolCallId,
    pub diff: Entity<Diff>,
}

impl From<ToolCallUpdateTerminal> for ToolCallUpdate {
    fn from(terminal: ToolCallUpdateTerminal) -> Self {
        Self::UpdateTerminal(terminal)
    }
}

#[derive(Debug, PartialEq)]
pub struct ToolCallUpdateTerminal {
    pub id: acp_v2::ToolCallId,
    pub terminal: Entity<Terminal>,
}

pub(super) fn markdown_for_raw_output(
    raw_output: &serde_json::Value,
    language_registry: &Arc<LanguageRegistry>,
    cx: &mut App,
) -> Option<Entity<Markdown>> {
    let text = raw_output_text(raw_output)?;
    Some(cx.new(|cx| Markdown::new_deferred(text, Some(language_registry.clone()), cx)))
}

pub(super) fn raw_output_text(raw_output: &serde_json::Value) -> Option<String> {
    match raw_output {
        serde_json::Value::Null => None,
        serde_json::Value::Bool(value) => Some(value.to_string()),
        serde_json::Value::Number(value) => Some(value.to_string()),
        serde_json::Value::String(value) => Some(value.clone()),
        value => {
            let pretty_json = to_string_pretty(value).unwrap_or_else(|_| value.to_string());
            Some(format!("```json\n{}\n```", pretty_json))
        }
    }
}

pub(super) fn update_markdown_in_place(markdown: &Entity<Markdown>, text: &str, cx: &mut App) {
    markdown.update(cx, |markdown, cx| {
        match text.strip_prefix(markdown.source().as_ref()) {
            Some("") => {}
            Some(suffix) => markdown.append(suffix, cx),
            None => markdown.reset(text.to_owned().into(), cx),
        }
    });
}
