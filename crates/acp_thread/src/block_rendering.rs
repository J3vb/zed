use super::{ContentBlock, ContentBlockView, RenderBlock};
use agent_client_protocol::v2::schema as acp_v2;
use gpui::Entity;
use markdown::Markdown;
use std::sync::Arc;
use ui::App;
use util::paths::PathStyle;

impl ContentBlock {
    pub(super) fn fenced_code_block(text: &str, language: Option<&str>) -> String {
        let fence_len = text
            .as_bytes()
            .chunk_by(|left, right| left == right)
            .filter(|chunk| chunk.first() == Some(&b'`'))
            .map(|chunk| chunk.len() + 1)
            .max()
            .unwrap_or(3)
            .max(3);
        let fence = "`".repeat(fence_len);

        let mut markdown = String::new();
        markdown.push_str(&fence);
        if let Some(language) = language {
            markdown.push_str(language);
        }
        markdown.push('\n');
        markdown.push_str(text);
        if !text.ends_with('\n') {
            markdown.push('\n');
        }
        markdown.push_str(&fence);
        markdown
    }

    pub(super) fn embedded_resource_string_contents(
        resource: &acp_v2::EmbeddedResource,
        path_style: PathStyle,
    ) -> String {
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(text) => {
                Self::resource_link_md(&text.uri, path_style)
            }
            acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => {
                Self::resource_link_md(&blob.uri, path_style)
            }
            _ => String::new(),
        }
    }

    fn embedded_resource_text(resource: &acp_v2::EmbeddedResource) -> &str {
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(text) => &text.text,
            acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => &blob.uri,
            _ => "",
        }
    }

    pub(super) fn embedded_resource_label(resource: &acp_v2::EmbeddedResource) -> &str {
        match &resource.resource {
            acp_v2::EmbeddedResourceResource::TextResourceContents(text) => &text.uri,
            acp_v2::EmbeddedResourceResource::BlobResourceContents(blob) => &blob.uri,
            _ => "",
        }
    }
}

impl<'a> ContentBlockView<'a> {
    pub fn embedded_resource(
        &self,
    ) -> Option<(&'a acp_v2::EmbeddedResource, Option<&'a Entity<Markdown>>)> {
        match &self.render {
            RenderBlock::EmbeddedResource { markdown } => match self.source {
                Some(acp_v2::ContentBlock::Resource(resource)) => {
                    Some((resource, markdown.as_ref()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    pub fn visible_content(&self, cx: &App) -> bool {
        match &self.render {
            RenderBlock::Markdown { markdown } | RenderBlock::Unsupported { markdown } => {
                !markdown.read(cx).source().trim().is_empty()
            }
            RenderBlock::EmbeddedResource { markdown, .. } => match markdown {
                Some(markdown) => !markdown.read(cx).source().trim().is_empty(),
                None => self.embedded_resource().is_some_and(|(resource, _)| {
                    !ContentBlock::embedded_resource_text(resource)
                        .trim()
                        .is_empty()
                }),
            },
            RenderBlock::ResourceLink | RenderBlock::Image { .. } => true,
        }
    }

    pub fn to_markdown(&self, cx: &'a App) -> &'a str {
        match &self.render {
            RenderBlock::Markdown { markdown } | RenderBlock::Unsupported { markdown } => {
                markdown.read(cx).source()
            }
            RenderBlock::EmbeddedResource { markdown, .. } => {
                if let Some(markdown) = markdown {
                    markdown.read(cx).source()
                } else {
                    self.embedded_resource().map_or("", |(resource, _)| {
                        ContentBlock::embedded_resource_label(resource)
                    })
                }
            }
            RenderBlock::ResourceLink => match self.source {
                Some(acp_v2::ContentBlock::ResourceLink(resource_link)) => &resource_link.uri,
                _ => "",
            },
            RenderBlock::Image { .. } => "`Image`",
        }
    }

    pub fn markdown(&self) -> Option<&'a Entity<Markdown>> {
        match &self.render {
            RenderBlock::Markdown { markdown } | RenderBlock::Unsupported { markdown } => {
                Some(markdown)
            }
            RenderBlock::EmbeddedResource { markdown, .. } => markdown.as_ref(),
            RenderBlock::ResourceLink | RenderBlock::Image { .. } => None,
        }
    }

    pub fn resource_link(&self) -> Option<&'a acp_v2::ResourceLink> {
        match &self.render {
            RenderBlock::ResourceLink => match self.source {
                Some(acp_v2::ContentBlock::ResourceLink(resource_link)) => Some(resource_link),
                _ => None,
            },
            _ => None,
        }
    }

    pub fn image(&self) -> Option<(&'a Arc<gpui::Image>, Option<gpui::Size<u32>>)> {
        match &self.render {
            RenderBlock::Image { image, dimensions } => Some((image, *dimensions)),
            _ => None,
        }
    }
}

pub(super) enum TextResourceRenderMode {
    Markdown,
    CodeBlock(Option<&'static str>),
}

pub(super) fn text_resource_render_mode(mime_type: Option<&str>) -> TextResourceRenderMode {
    let Some(mime_type) = mime_type else {
        return TextResourceRenderMode::CodeBlock(None);
    };
    let Ok(mime) = mime_type.parse::<mime::Mime>() else {
        return TextResourceRenderMode::CodeBlock(None);
    };

    let type_ = mime.type_().as_str();
    let subtype = mime.subtype().as_str();
    let suffix = mime.suffix().map(|suffix| suffix.as_str());

    if matches!(
        (type_, subtype),
        ("text", "markdown") | ("text", "x-markdown")
    ) {
        return TextResourceRenderMode::Markdown;
    }

    let language = match (type_, subtype, suffix) {
        (_, "json", _) | (_, _, Some("json")) => Some("json"),
        (_, "xml", _) | (_, _, Some("xml")) => Some("xml"),
        ("text", "html", _) => Some("html"),
        ("text", "css", _) => Some("css"),
        ("text", "csv", _) => Some("csv"),
        ("text", "tab-separated-values", _) => Some("tsv"),
        ("text", "javascript", _) | ("application", "javascript", _) => Some("javascript"),
        ("application", "x-javascript", _) => Some("javascript"),
        ("text", "typescript", _) | ("application", "typescript", _) => Some("typescript"),
        ("text", "x-shellscript", _) | ("application", "x-shellscript", _) => Some("sh"),
        ("application", "x-sh", _) => Some("sh"),
        ("text", "x-python", _) => Some("python"),
        ("text", "x-rust", _) => Some("rust"),
        ("text", "x-go", _) => Some("go"),
        ("text", "x-ruby", _) => Some("ruby"),
        ("text", "x-c", _) => Some("c"),
        // `mime` parses `text/x-c++` as subtype `x-c+` with an empty suffix.
        ("text", "x-c+", Some("")) => Some("cpp"),
        ("text", "plain", _) => None,
        ("text", _, _) => None,
        ("application", "graphql", _) => Some("graphql"),
        ("application", "toml", _) => Some("toml"),
        ("application", "yaml", _) | ("application", "x-yaml", _) => Some("yaml"),
        (_, _, Some("yaml" | "yml")) => Some("yaml"),
        _ => return TextResourceRenderMode::CodeBlock(None),
    };

    TextResourceRenderMode::CodeBlock(language)
}
