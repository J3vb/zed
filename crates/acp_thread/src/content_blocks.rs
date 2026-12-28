use super::*;

#[derive(Debug, PartialEq, Clone)]
pub struct ContentBlock {
    pub(super) render: RenderBlock,
    pub(super) source: Option<acp_v2::ContentBlock>,
}

#[derive(Debug, PartialEq, Clone)]
pub(super) enum RenderBlock {
    Markdown {
        markdown: Entity<Markdown>,
    },
    EmbeddedResource {
        markdown: Option<Entity<Markdown>>,
    },
    ResourceLink,
    Image {
        image: Arc<gpui::Image>,
        dimensions: Option<gpui::Size<u32>>,
    },
    Unsupported {
        markdown: Entity<Markdown>,
    },
}

#[derive(Clone, Copy)]
pub struct ContentBlockView<'a> {
    pub(super) render: &'a RenderBlock,
    pub(super) source: Option<&'a acp_v2::ContentBlock>,
}

impl ContentBlock {
    pub fn from_markdown(markdown: Entity<Markdown>) -> Self {
        Self {
            render: RenderBlock::Markdown { markdown },
            source: None,
        }
    }

    #[cfg(test)]
    pub(super) fn plain_markdown(&self) -> Option<&Entity<Markdown>> {
        match &self.render {
            RenderBlock::Markdown { markdown } => Some(markdown),
            _ => None,
        }
    }

    #[cfg(test)]
    pub(super) fn unsupported_content(&self) -> Option<&acp_v2::ContentBlock> {
        self.as_view().unsupported_content()
    }

    pub fn new_output(
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Self {
        match block {
            acp_v2::ContentBlock::Text(text) => {
                Self::create_markdown_block(text.text, language_registry, cx)
            }
            block => {
                let render = Self::render_from_source(&block, language_registry, cx);
                let source = match render {
                    RenderBlock::EmbeddedResource { .. }
                    | RenderBlock::ResourceLink
                    | RenderBlock::Unsupported { .. } => Some(block),
                    RenderBlock::Markdown { .. } | RenderBlock::Image { .. } => None,
                };
                Self { render, source }
            }
        }
    }

    pub(super) fn new_tool_content(
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Self {
        let render = Self::render_from_source(&block, language_registry, cx);
        Self {
            render,
            source: Some(block),
        }
    }

    pub(super) fn update_tool_content(
        &mut self,
        block: acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) {
        let reused = match (self.source.as_ref(), &block) {
            (Some(acp_v2::ContentBlock::Text(old)), acp_v2::ContentBlock::Text(new))
                if matches!(self.render, RenderBlock::Markdown { .. }) =>
            {
                if old.text != new.text {
                    self.update_text_in_place(&block, cx);
                }
                true
            }
            (Some(acp_v2::ContentBlock::Image(old)), acp_v2::ContentBlock::Image(new)) => {
                old.data == new.data && old.mime_type == new.mime_type
            }
            (Some(acp_v2::ContentBlock::Resource(old)), acp_v2::ContentBlock::Resource(new)) => {
                match (&old.resource, &new.resource) {
                    (
                        acp_v2::EmbeddedResourceResource::TextResourceContents(_),
                        acp_v2::EmbeddedResourceResource::TextResourceContents(new),
                    ) => {
                        if let RenderBlock::EmbeddedResource {
                            markdown: Some(markdown),
                        } = &self.render
                        {
                            update_markdown_in_place(
                                markdown,
                                &Self::text_resource_markdown(new),
                                cx,
                            );
                            true
                        } else {
                            false
                        }
                    }
                    (
                        acp_v2::EmbeddedResourceResource::BlobResourceContents(old),
                        acp_v2::EmbeddedResourceResource::BlobResourceContents(new),
                    ) => old.blob == new.blob && old.mime_type == new.mime_type,
                    _ => false,
                }
            }
            (Some(acp_v2::ContentBlock::Audio(_)), acp_v2::ContentBlock::Audio(_))
            | (Some(acp_v2::ContentBlock::Other(_)), acp_v2::ContentBlock::Other(_)) => true,
            (Some(previous), _) => previous == &block,
            _ => false,
        };
        if !reused {
            self.render = Self::render_from_source(&block, language_registry, cx);
        }
        self.source = Some(block);
    }

    pub(super) fn render_from_source(
        block: &acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> RenderBlock {
        match block {
            acp_v2::ContentBlock::Resource(resource) => {
                if let Some((image, dimensions)) = Self::decode_embedded_resource_image(resource) {
                    return RenderBlock::Image { image, dimensions };
                }
                if matches!(
                    &resource.resource,
                    acp_v2::EmbeddedResourceResource::TextResourceContents(_)
                        | acp_v2::EmbeddedResourceResource::BlobResourceContents(_)
                ) {
                    let markdown =
                        Self::embedded_resource_markdown(resource, language_registry, cx);
                    RenderBlock::EmbeddedResource { markdown }
                } else {
                    Self::unsupported(block, language_registry, cx)
                }
            }
            acp_v2::ContentBlock::Image(image) => {
                if let Some((image, dimensions)) = Self::decode_image(image) {
                    RenderBlock::Image { image, dimensions }
                } else {
                    RenderBlock::Unsupported {
                        markdown: Self::create_markdown(
                            "Image content could not be displayed.".into(),
                            language_registry,
                            cx,
                        ),
                    }
                }
            }
            acp_v2::ContentBlock::ResourceLink(_) => RenderBlock::ResourceLink,
            acp_v2::ContentBlock::Text(text) => RenderBlock::Markdown {
                markdown: Self::create_markdown(text.text.clone(), language_registry, cx),
            },
            acp_v2::ContentBlock::Other(_) => Self::unsupported(block, language_registry, cx),
            _ => Self::unsupported(block, language_registry, cx),
        }
    }

    fn unsupported(
        content: &acp_v2::ContentBlock,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> RenderBlock {
        let description = match content {
            acp_v2::ContentBlock::Audio(_) => "Audio content is not supported.",
            acp_v2::ContentBlock::Other(_) => "Unknown content type is not supported.",
            _ => "This content is not supported.",
        };
        RenderBlock::Unsupported {
            markdown: Self::create_markdown(description.into(), language_registry, cx),
        }
    }

    /// Updates a Markdown block in place from a streaming text `block`, reusing
    /// the existing `Markdown` entity rather than recreating it. Appends only the
    /// new suffix when the update is a continuation (the common streaming case),
    /// otherwise re-sets the source. Returns `false` when an in-place update isn't
    /// applicable, so the caller can fall back to replacing the block wholesale.
    ///
    /// Recreating the entity on every streamed snapshot causes the rendered
    /// element to tear down and rebuild, which flickers badly.
    pub fn update_text_in_place(&mut self, block: &acp_v2::ContentBlock, cx: &mut App) -> bool {
        let RenderBlock::Markdown { markdown } = &self.render else {
            return false;
        };
        let acp_v2::ContentBlock::Text(text_content) = block else {
            return false;
        };
        update_markdown_in_place(markdown, &text_content.text, cx);
        true
    }

    fn decode_image(
        image_content: &acp_v2::ImageContent,
    ) -> Option<(Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        Self::decode_image_data(&image_content.data, image_content.mime_type.as_ref())
    }

    fn decode_embedded_resource_image(
        resource: &acp_v2::EmbeddedResource,
    ) -> Option<(Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        let acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) = &resource.resource
        else {
            return None;
        };
        let mime_type = blob.mime_type.as_ref()?.as_ref();
        Self::decode_image_data(&blob.blob, mime_type)
    }

    fn decode_image_data(
        data: &str,
        mime_type: &str,
    ) -> Option<(Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        use base64::Engine as _;

        let bytes = base64::engine::general_purpose::STANDARD
            .decode(data.as_bytes())
            .ok()?;
        let format = gpui::ImageFormat::from_mime_type(mime_type)?;
        let dimensions = Self::image_dimensions(&bytes, &format);
        Some((Arc::new(gpui::Image::from_bytes(format, bytes)), dimensions))
    }

    fn image_dimensions(bytes: &[u8], format: &gpui::ImageFormat) -> Option<gpui::Size<u32>> {
        let format = language_model::raster_image_format(format)?;

        image::ImageReader::with_format(std::io::Cursor::new(bytes), format)
            .into_dimensions()
            .ok()
            .map(|(width, height)| gpui::Size { width, height })
    }

    fn create_markdown_block(
        content: String,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> ContentBlock {
        ContentBlock {
            render: RenderBlock::Markdown {
                markdown: Self::create_markdown(content, language_registry, cx),
            },
            source: None,
        }
    }

    pub(super) fn create_markdown(
        content: String,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Entity<Markdown> {
        cx.new(|cx| {
            Markdown::new_with_options(
                content.into(),
                Some(language_registry.clone()),
                None,
                MarkdownOptions {
                    render_mermaid_diagrams: true,
                    render_metadata_blocks: true,
                    defer_parsing: true,
                    ..Default::default()
                },
                cx,
            )
        })
    }

    fn embedded_resource_markdown(
        resource: &acp_v2::EmbeddedResource,
        language_registry: &Arc<LanguageRegistry>,
        cx: &mut App,
    ) -> Option<Entity<Markdown>> {
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(text) => Some(
                Self::create_markdown(Self::text_resource_markdown(text), language_registry, cx),
            ),
            acp_v2::EmbeddedResourceResource::BlobResourceContents(_) => None,
            _ => None,
        }
    }

    pub(super) fn text_resource_markdown(resource: &acp_v2::TextResourceContents) -> String {
        match text_resource_render_mode(resource.mime_type.as_ref().map(AsRef::as_ref)) {
            TextResourceRenderMode::Markdown => resource.text.clone(),
            TextResourceRenderMode::CodeBlock(language) => {
                Self::fenced_code_block(&resource.text, language)
            }
        }
    }

    pub fn as_view(&self) -> ContentBlockView<'_> {
        ContentBlockView {
            render: &self.render,
            source: self.source.as_ref(),
        }
    }

    pub fn text_content<'a>(&'a self, cx: &'a App) -> Option<&'a str> {
        self.as_view().text_content(cx)
    }

    pub fn visible_content(&self, cx: &App) -> bool {
        self.as_view().visible_content(cx)
    }

    pub fn to_markdown<'a>(&'a self, cx: &'a App) -> &'a str {
        self.as_view().to_markdown(cx)
    }

    pub fn markdown(&self) -> Option<&Entity<Markdown>> {
        self.as_view().markdown()
    }

    pub fn image(&self) -> Option<(&Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        self.as_view().image()
    }

    pub(super) fn resource_link_md(uri: &str, path_style: PathStyle) -> String {
        if let Some(uri) = MentionUri::parse(uri, path_style).log_err() {
            uri.as_link().to_string()
        } else {
            uri.to_string()
        }
    }
}

impl<'a> ContentBlockView<'a> {
    #[cfg(test)]
    pub(super) fn unsupported_content(&self) -> Option<&'a acp_v2::ContentBlock> {
        match self.render {
            RenderBlock::Unsupported { .. } => self.source,
            _ => None,
        }
    }

    pub fn text_content(&self, cx: &'a App) -> Option<&'a str> {
        match &self.render {
            RenderBlock::Markdown { markdown } | RenderBlock::Unsupported { markdown } => {
                Some(markdown.read(cx).source())
            }
            RenderBlock::EmbeddedResource { .. } => {
                self.embedded_resource()
                    .and_then(|(resource, _)| match &resource.resource {
                        acp_v2::EmbeddedResourceResource::TextResourceContents(text) => {
                            Some(text.text.as_str())
                        }
                        _ => None,
                    })
            }
            RenderBlock::ResourceLink | RenderBlock::Image { .. } => None,
        }
    }
}
