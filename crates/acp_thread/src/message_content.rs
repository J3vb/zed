use super::{ContentBlock, ContentBlockView, RenderBlock, update_markdown_in_place};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::Entity;
use itertools::Itertools;
use language::LanguageRegistry;
use markdown::Markdown;
use std::borrow::Cow;
use std::sync::Arc;
use ui::App;
use util::paths::PathStyle;

#[derive(Debug)]
pub struct MessageContent {
    pub(super) source_blocks: Vec<acp_v2::ContentBlock>,
    pub(super) source_version: MessageContentVersion,
    blocks: Vec<RenderedMessageBlock>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MessageContentVersion(pub(super) u64);

impl MessageContentVersion {
    fn next() -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT_VERSION: AtomicU64 = AtomicU64::new(0);
        Self(NEXT_VERSION.fetch_add(1, Ordering::Relaxed))
    }
}

impl Default for MessageContent {
    fn default() -> Self {
        Self {
            source_blocks: Vec::new(),
            source_version: MessageContentVersion::next(),
            blocks: Vec::new(),
        }
    }
}

impl PartialEq for MessageContent {
    fn eq(&self, other: &Self) -> bool {
        self.source_blocks == other.source_blocks && self.blocks == other.blocks
    }
}

#[derive(Debug, PartialEq)]
struct RenderedMessageBlock {
    render: RenderBlock,
    source_index: Option<usize>,
}

enum DesiredMessageBlock {
    Markdown(String),
    Source(usize),
}

impl MessageContent {
    pub fn new(
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) -> Self {
        let mut content = Self::default();
        content.append(block, language_registry, path_style, cx);
        content
    }

    /// Original content blocks, including text not yet revealed by streaming.
    pub fn source_blocks(&self) -> &[acp_v2::ContentBlock] {
        &self.source_blocks
    }

    /// Lets readers retain local UI state without caching another copy of the source.
    /// Also distinguishes different content owners; independent of protocol message IDs.
    pub fn source_version(&self) -> MessageContentVersion {
        self.source_version
    }

    pub(super) fn shrink_source_capacity(&mut self) {
        self.source_blocks.shrink_to_fit();
    }

    pub fn blocks(&self) -> impl ExactSizeIterator<Item = ContentBlockView<'_>> {
        self.blocks.iter().map(|block| ContentBlockView {
            render: &block.render,
            source: block
                .source_index
                .and_then(|index| self.source_blocks.get(index)),
        })
    }

    pub fn markdowns(&self) -> impl Iterator<Item = &Entity<Markdown>> {
        self.blocks().filter_map(|block| block.markdown())
    }

    pub(super) fn images(&self) -> impl Iterator<Item = &Arc<gpui::Image>> {
        self.blocks().filter_map(|block| Some(block.image()?.0))
    }

    pub fn visible_content(&self, cx: &App) -> bool {
        self.blocks().any(|block| block.visible_content(cx))
    }

    pub fn to_markdown(&self, cx: &App) -> String {
        self.blocks()
            .map(|block| block.to_markdown(cx))
            .filter(|text| !text.is_empty())
            .join("\n\n")
    }

    pub(super) fn trailing_text(&self) -> Option<&Entity<Markdown>> {
        match &self.blocks.last()?.render {
            RenderBlock::Markdown { markdown } => Some(markdown),
            _ => None,
        }
    }

    pub fn append(
        &mut self,
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) {
        self.append_rendered(&block, language_registry, path_style, cx);
        self.source_blocks.push(block);
        self.source_version = MessageContentVersion::next();
    }

    pub(super) fn append_compaction_summary(
        &mut self,
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        // Compaction links remain separate blocks rather than joining streamed message text.
        if let acp_v2::ContentBlock::Text(text) = &block {
            if let Some(markdown) = self.trailing_text() {
                markdown.update(cx, |markdown, cx| markdown.append(&text.text, cx));
            } else {
                self.blocks.push(RenderedMessageBlock {
                    render: RenderBlock::Markdown {
                        markdown: ContentBlock::create_markdown(
                            text.text.clone(),
                            language_registry,
                            cx,
                        ),
                    },
                    source_index: None,
                });
            }
        } else {
            self.blocks.push(RenderedMessageBlock {
                render: ContentBlock::render_from_source(&block, language_registry, cx),
                source_index: Some(self.source_blocks.len()),
            });
        }
        self.source_blocks.push(block);
        self.source_version = MessageContentVersion::next();
    }

    fn append_rendered(
        &mut self,
        block: &acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) {
        if let Some(text) = Self::inline_text(block, path_style, false, self.blocks.is_empty()) {
            self.append_text(&text, language_registry, cx);
        } else {
            let render = ContentBlock::render_from_source(block, language_registry, cx);
            let source_index = match render {
                RenderBlock::EmbeddedResource { .. }
                | RenderBlock::Unsupported { .. }
                | RenderBlock::Image { .. } => Some(self.source_blocks.len()),
                _ => None,
            };
            self.blocks.push(RenderedMessageBlock {
                render,
                source_index,
            });
        }
    }

    fn inline_text(
        block: &acp_v2::ContentBlock,
        path_style: PathStyle,
        prompt: bool,
        leading: bool,
    ) -> Option<Cow<'_, str>> {
        match block {
            acp_v2::ContentBlock::Text(text) => Some(Cow::Borrowed(&text.text)),
            acp_v2::ContentBlock::ResourceLink(resource) => {
                let mut text = ContentBlock::resource_link_md(&resource.uri, path_style);
                if leading {
                    // A leading link separates the next streamed text chunk.
                    text.push('\n');
                }
                Some(Cow::Owned(text))
            }
            acp_v2::ContentBlock::Resource(resource)
                if prompt
                    && matches!(
                        resource.resource,
                        acp_v2::EmbeddedResourceResource::TextResourceContents(_)
                    ) =>
            {
                Some(Cow::Owned(ContentBlock::embedded_resource_string_contents(
                    resource, path_style,
                )))
            }
            _ => None,
        }
    }

    fn append_text(&mut self, text: &str, language_registry: &Arc<LanguageRegistry>, cx: &mut App) {
        if text.is_empty() {
            return;
        }
        if let Some(markdown) = self.trailing_text() {
            markdown.update(cx, |markdown, cx| markdown.append(text, cx));
        } else {
            self.blocks.push(RenderedMessageBlock {
                render: RenderBlock::Markdown {
                    markdown: ContentBlock::create_markdown(text.to_owned(), language_registry, cx),
                },
                source_index: None,
            });
        }
    }

    pub(super) fn append_deferred_text(&mut self, text: acp_v2::TextContent) -> usize {
        let index = self.source_blocks.len();
        self.source_blocks.push(acp_v2::ContentBlock::Text(text));
        self.source_version = MessageContentVersion::next();
        index
    }

    pub(super) fn append_prompt(
        &mut self,
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) {
        if let Some(text) = Self::inline_text(&block, path_style, true, self.blocks.is_empty()) {
            self.append_text(&text, language_registry, cx);
        } else {
            self.append_rendered(&block, language_registry, path_style, cx);
        }
        self.source_blocks.push(block);
        self.source_version = MessageContentVersion::next();
    }

    pub(super) fn replace(
        &mut self,
        blocks: Vec<acp_v2::ContentBlock>,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) {
        self.replace_blocks(blocks, language_registry, path_style, false, cx);
    }

    pub(super) fn replace_prompt(
        &mut self,
        blocks: Vec<acp_v2::ContentBlock>,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        cx: &mut App,
    ) {
        self.replace_blocks(blocks, language_registry, path_style, true, cx);
    }

    fn replace_blocks(
        &mut self,
        blocks: Vec<acp_v2::ContentBlock>,
        language_registry: &Arc<LanguageRegistry>,
        path_style: PathStyle,
        prompt: bool,
        cx: &mut App,
    ) {
        if self.source_blocks != blocks {
            self.source_version = MessageContentVersion::next();
        }
        let mut desired = Vec::<DesiredMessageBlock>::new();
        for (source_index, block) in blocks.iter().enumerate() {
            if let Some(text) = Self::inline_text(block, path_style, prompt, desired.is_empty()) {
                if text.is_empty() {
                    continue;
                }
                if let Some(DesiredMessageBlock::Markdown(previous)) = desired.last_mut() {
                    previous.push_str(&text);
                } else {
                    desired.push(DesiredMessageBlock::Markdown(text.into_owned()));
                }
            } else {
                desired.push(DesiredMessageBlock::Source(source_index));
            }
        }

        let previous_blocks = std::mem::take(&mut self.blocks);
        let previous_sources = std::mem::replace(&mut self.source_blocks, blocks);
        self.blocks = desired
            .into_iter()
            .enumerate()
            .map(|(render_index, desired)| {
                let previous = previous_blocks.get(render_index);
                match desired {
                    DesiredMessageBlock::Markdown(text) => {
                        let markdown = match previous.map(|block| &block.render) {
                            Some(RenderBlock::Markdown { markdown }) => {
                                update_markdown_in_place(markdown, &text, cx);
                                markdown.clone()
                            }
                            _ => ContentBlock::create_markdown(text, language_registry, cx),
                        };
                        RenderedMessageBlock {
                            render: RenderBlock::Markdown { markdown },
                            source_index: None,
                        }
                    }
                    DesiredMessageBlock::Source(source_index) => {
                        let source = &self.source_blocks[source_index];
                        let previous_source = previous
                            .and_then(|block| block.source_index)
                            .and_then(|index| previous_sources.get(index));
                        let render = previous
                            .and_then(|block| {
                                Self::reuse_render(&block.render, previous_source, source, cx)
                            })
                            .unwrap_or_else(|| {
                                ContentBlock::render_from_source(source, language_registry, cx)
                            });
                        RenderedMessageBlock {
                            render,
                            source_index: Some(source_index),
                        }
                    }
                }
            })
            .collect();
    }

    fn reuse_render(
        previous: &RenderBlock,
        previous_source: Option<&acp_v2::ContentBlock>,
        source: &acp_v2::ContentBlock,
        cx: &mut App,
    ) -> Option<RenderBlock> {
        if previous_source == Some(source) {
            return Some(previous.clone());
        }
        match (previous, source) {
            (RenderBlock::Image { .. }, _)
                if Self::image_data(previous_source?) == Self::image_data(source)
                    && Self::image_data(source).is_some() =>
            {
                Some(previous.clone())
            }
            (
                RenderBlock::EmbeddedResource {
                    markdown: Some(markdown),
                },
                acp_v2::ContentBlock::Resource(resource),
            ) if matches!(
                &resource.resource,
                acp_v2::EmbeddedResourceResource::TextResourceContents(_)
            ) =>
            {
                let acp_v2::EmbeddedResourceResource::TextResourceContents(text) =
                    &resource.resource
                else {
                    return None;
                };
                update_markdown_in_place(markdown, &ContentBlock::text_resource_markdown(text), cx);
                Some(previous.clone())
            }
            (
                RenderBlock::EmbeddedResource { markdown: None },
                acp_v2::ContentBlock::Resource(resource),
            ) if matches!(
                &resource.resource,
                acp_v2::EmbeddedResourceResource::BlobResourceContents(_)
            ) && Self::image_data(source).is_none() =>
            {
                Some(previous.clone())
            }
            (RenderBlock::Unsupported { .. }, acp_v2::ContentBlock::Image(_))
                if matches!(previous_source, Some(acp_v2::ContentBlock::Image(_)))
                    && Self::image_data(previous_source?) == Self::image_data(source) =>
            {
                Some(previous.clone())
            }
            (RenderBlock::Unsupported { .. }, acp_v2::ContentBlock::Audio(_))
                if matches!(previous_source, Some(acp_v2::ContentBlock::Audio(_))) =>
            {
                Some(previous.clone())
            }
            (RenderBlock::Unsupported { .. }, acp_v2::ContentBlock::Other(_))
                if matches!(previous_source, Some(acp_v2::ContentBlock::Other(_))) =>
            {
                Some(previous.clone())
            }
            _ => None,
        }
    }

    fn image_data(block: &acp_v2::ContentBlock) -> Option<(&str, &str)> {
        match block {
            acp_v2::ContentBlock::Image(image) => Some((&image.data, image.mime_type.as_ref())),
            acp_v2::ContentBlock::Resource(resource) => match &resource.resource {
                acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => {
                    Some((&blob.blob, blob.mime_type.as_ref()?.as_ref()))
                }
                _ => None,
            },
            _ => None,
        }
    }
}
