use super::{Event, Workspace, WorkspaceSettings, ui};
use crate::item::ItemBufferKind;
use gpui::{App, Context, SystemWindowTabController};
use project::{Project, ProjectPath};
use release_channel::ReleaseChannel;
use settings::{Settings, SettingsStore};
use ui::Window;
use ui::prelude::*;

/// Which optional window-title variables are actually referenced by the active
/// template. Used to skip expensive lookups when the template doesn't need them.
pub(super) struct WindowTitleNeeds {
    pub(super) file_path: bool,
    pub(super) relative_path: bool,
    pub(super) file_stem: bool,
    pub(super) remote: bool,
    pub(super) app_name: bool,
    pub(super) branch: bool,
}

impl WindowTitleNeeds {
    pub(super) fn from_template(template: &str) -> Self {
        Self {
            file_path: template.contains("${filePath}"),
            relative_path: template.contains("${relativePath}"),
            file_stem: template.contains("${fileStem}"),
            remote: template.contains("${remoteName}") || template.contains("${remoteHost}"),
            app_name: template.contains("${appName}"),
            branch: template.contains("${branch}"),
        }
    }
}

#[derive(Default)]
pub(super) struct WindowTitleContext {
    pub(super) project_name: String,
    pub(super) file_name: Option<String>,
    pub(super) file_path: Option<String>,
    pub(super) relative_path: Option<String>,
    pub(super) file_stem: Option<String>,
    pub(super) remote_name: Option<String>,
    pub(super) remote_host: Option<String>,
    pub(super) app_name: &'static str,
    pub(super) branch: Option<String>,
}

enum WindowTitleTemplatePart<'a> {
    Literal(&'a str),
    Variable(&'a str),
    Separator,
}

impl WindowTitleContext {
    fn value_for(&self, variable: &str) -> Option<&str> {
        match variable {
            "projectName" => Some(self.project_name.as_str()),
            "fileName" => self.file_name.as_deref(),
            "filePath" => self.file_path.as_deref(),
            "relativePath" => self.relative_path.as_deref(),
            "fileStem" => self.file_stem.as_deref(),
            "remoteName" => self.remote_name.as_deref(),
            "remoteHost" => self.remote_host.as_deref(),
            "appName" => Some(self.app_name),
            "branch" => self.branch.as_deref(),
            // Unknown placeholders collapse like missing values so imported and
            // native templates follow the same rendering rules.
            _ => None,
        }
    }
}

fn parse_window_title_format(template: &str) -> Vec<WindowTitleTemplatePart<'_>> {
    let mut parts = Vec::new();
    let mut start = 0;

    // Keep this placeholder scan in sync with the importer in
    // settings/src/vscode_import.rs.
    while let Some(offset) = template[start..].find("${") {
        let variable_start = start + offset;
        if variable_start > start {
            parts.push(WindowTitleTemplatePart::Literal(
                &template[start..variable_start],
            ));
        }

        let content_start = variable_start + 2;
        let Some(content_end_offset) = template[content_start..].find('}') else {
            parts.push(WindowTitleTemplatePart::Literal(
                &template[variable_start..],
            ));
            return parts;
        };

        let content_end = content_start + content_end_offset;
        let variable = &template[content_start..content_end];
        if variable == "separator" {
            parts.push(WindowTitleTemplatePart::Separator);
        } else {
            parts.push(WindowTitleTemplatePart::Variable(variable));
        }

        start = content_end + 1;
    }

    if start < template.len() {
        parts.push(WindowTitleTemplatePart::Literal(&template[start..]));
    }

    parts
}

pub(super) fn render_window_title_format(
    template: &str,
    separator: &str,
    context: &WindowTitleContext,
) -> String {
    let parts = parse_window_title_format(template);
    let mut segments = Vec::new();
    let mut current_segment = String::new();

    for part in parts {
        match part {
            WindowTitleTemplatePart::Literal(text) => current_segment.push_str(text),
            WindowTitleTemplatePart::Variable(variable) => {
                if let Some(value) = context.value_for(variable) {
                    current_segment.push_str(value);
                }
            }
            WindowTitleTemplatePart::Separator => {
                if !current_segment.is_empty() {
                    segments.push(std::mem::take(&mut current_segment));
                }
            }
        }
    }

    if !current_segment.is_empty() {
        segments.push(current_segment);
    }

    segments.join(separator)
}

impl Workspace {
    pub(crate) fn active_item_path_changed(
        &mut self,
        focus_changed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        cx.emit(Event::ActiveItemChanged);
        let active_entry = self.active_project_path(cx);
        let active_project_path_changed =
            self.last_active_project_path.as_ref() != active_entry.as_ref();
        self.project.update(cx, |project, cx| {
            project.set_active_path(active_entry.clone(), cx)
        });

        // Infer the active repository only from singleton items.
        // A multibuffer's active path represents the cursor's location within
        // an aggregate view, so we assume it's not the user's intent to switch
        // repositories.
        if focus_changed
            && let Some(project_path) = &active_entry
            && self
                .active_item(cx)
                .is_some_and(|item| item.buffer_kind(cx) == ItemBufferKind::Singleton)
        {
            let git_store_entity = self.project.read(cx).git_store().clone();
            git_store_entity.update(cx, |git_store, cx| {
                git_store.set_active_repo_for_path(project_path, cx);
            });
        }

        if active_project_path_changed {
            match active_entry.as_ref() {
                None => self.last_active_project_path = None,
                Some(path)
                    if !self.is_deleted_history_path(path, cx)
                        && self.remember_navigation_history_path(path, cx) =>
                {
                    self.serialize_workspace(window, cx);
                }
                Some(_) => {}
            }
        }

        self.update_window_title(window, cx);
    }

    /// Whether this workspace may write the platform window's title and edited
    /// indicator.
    ///
    /// In a multi-workspace window several workspaces share one platform
    /// window, so only the active one is allowed to write that chrome —
    /// otherwise a background workspace's project/item events would clobber the
    /// active workspace's title. `MultiWorkspace` publishes the active
    /// workspace's id into the shared `active_workspace_id` cell, which we
    /// simply compare against our own id. A workspace with no shared cell (e.g.
    /// a plain test window) owns its window unconditionally.
    pub(super) fn owns_window_chrome(&self) -> bool {
        match &self.active_workspace_id {
            Some(active_workspace_id) => active_workspace_id.get() == self.weak_self.entity_id(),
            None => true,
        }
    }

    pub(super) fn update_window_title(&mut self, window: &mut Window, cx: &mut App) {
        if !self.owns_window_chrome() {
            return;
        }
        self.apply_window_title(window, cx);
    }

    /// Whether the active window-title template references `${branch}`, and so
    /// can be affected by Git repository events.
    pub(super) fn window_title_needs_branch(&self, cx: &App) -> bool {
        WindowTitleNeeds::from_template(&WorkspaceSettings::get_global(cx).window_title_format)
            .branch
    }

    fn apply_window_title(&mut self, window: &mut Window, cx: &mut App) {
        let project = self.project().read(cx);
        let active_project_path = self.active_item(cx).and_then(|item| item.project_path(cx));
        let settings = WorkspaceSettings::get_global(cx);
        let template = settings.window_title_format.as_str();
        let separator = settings.window_title_separator.as_str();
        let settings_changed = self.last_window_title_settings.as_ref().is_none_or(
            |(last_template, last_separator)| {
                (last_template.as_str(), last_separator.as_str()) != (template, separator)
            },
        );
        if settings_changed {
            self.last_window_title_settings = Some((template.to_string(), separator.to_string()));
        }
        let needs = WindowTitleNeeds::from_template(template);
        let context =
            Self::window_title_context(&project, active_project_path.as_ref(), &needs, cx);
        let mut title = render_window_title_format(template, separator, &context);
        // Keep the normal title when a custom template resolves entirely to
        // empty or unknown placeholders.
        if title.trim().is_empty()
            && let Some(default_template) = cx
                .global::<SettingsStore>()
                .raw_default_settings()
                .workspace
                .window_title_format
                .as_deref()
        {
            let needs = WindowTitleNeeds::from_template(default_template);
            let context =
                Self::window_title_context(&project, active_project_path.as_ref(), &needs, cx);
            title = render_window_title_format(default_template, separator, &context);
        }

        if project.is_via_collab() {
            title.push_str(" ↙");
        } else if project.is_shared() {
            title.push_str(" ↗");
        }

        let document_path = active_project_path
            .as_ref()
            .and_then(|path| project.absolute_path(path, cx));
        window.set_document_path(document_path.as_deref());

        if let Some(last_title) = self.last_window_title.as_ref()
            && &title == last_title
        {
            return;
        }
        window.set_window_title(&title);
        SystemWindowTabController::update_tab_title(
            cx,
            window.window_handle().window_id(),
            SharedString::from(&title),
        );
        self.last_window_title = Some(title);
    }

    fn is_window_edited(&self, cx: &App) -> bool {
        !self.project.read(cx).is_disconnected(cx) && !self.dirty_items.is_empty()
    }

    fn window_title_context(
        project: &Project,
        project_path: Option<&ProjectPath>,
        needs: &WindowTitleNeeds,
        cx: &App,
    ) -> WindowTitleContext {
        let project_name = project_window_title(project, cx);
        let path_style = project.path_style(cx);

        let (file_name, file_path, relative_path, file_stem) = project_path
            .map(|project_path| {
                let file_name = project_path
                    .path
                    .file_name()
                    .map(|file_name| file_name.to_string())
                    .or_else(|| {
                        Some(
                            project
                                .worktree_for_id(project_path.worktree_id, cx)?
                                .read(cx)
                                .root_name_str()
                                .to_string(),
                        )
                    });
                let file_path = if needs.file_path {
                    project
                        .absolute_path(project_path, cx)
                        .map(|path| path.to_string_lossy().into_owned())
                } else {
                    None
                };
                let relative_path = if needs.relative_path {
                    (!project_path.path.as_unix_str().is_empty())
                        .then(|| project_path.path.display(path_style).to_string())
                } else {
                    None
                };
                let file_stem = if needs.file_stem {
                    project_path.path.file_stem().map(|s| s.to_string())
                } else {
                    None
                };
                (file_name, file_path, relative_path, file_stem)
            })
            .unwrap_or((None, None, None, None));

        let remote_options = if needs.remote {
            project.remote_connection_options(cx)
        } else {
            None
        };
        let remote_name = remote_options.map(|o| o.display_name());
        let remote_host = remote_options.map(|o| o.host());

        let branch = if needs.branch {
            project
                .active_repository(cx)
                .and_then(|repo| repo.read(cx).branch.as_ref().map(|b| b.name().to_owned()))
        } else {
            None
        };

        WindowTitleContext {
            project_name,
            file_name,
            file_path,
            relative_path,
            file_stem,
            remote_name,
            remote_host,
            app_name: if needs.app_name {
                ReleaseChannel::try_global(cx)
                    .unwrap_or(ReleaseChannel::Stable)
                    .display_name()
            } else {
                ""
            },
            branch,
        }
    }

    pub(super) fn update_window_edited(&mut self, window: &mut Window, cx: &mut App) {
        if !self.owns_window_chrome() {
            return;
        }
        let is_edited = self.is_window_edited(cx);
        if is_edited != self.window_edited {
            self.window_edited = is_edited;
            window.set_window_edited(self.window_edited);
        }
    }

    /// Re-applies this workspace's title and edited indicator to the platform
    /// window, bypassing the change-detection caches.
    ///
    /// Several workspaces can share a single platform window (a multi-workspace
    /// window). The `last_window_title`/`window_edited` caches assume the
    /// window's title and edited state reflect *this* workspace, but after the
    /// active workspace changes those values may have been set by a different
    /// workspace. Clearing the caches forces the values to be re-applied so the
    /// window reflects the newly-active workspace.
    ///
    /// This is only ever invoked for the workspace that just became active, so
    /// it writes directly rather than going through `update_window_title` /
    /// `update_window_edited`, whose change-detection caches would otherwise
    /// suppress the write when this workspace's computed title/edited state
    /// matches what *it* last set (even though the shared window currently
    /// shows a different workspace's state).
    pub fn refresh_window_state(&mut self, window: &mut Window, cx: &mut App) {
        self.last_window_title = None;
        self.apply_window_title(window, cx);

        self.window_edited = self.is_window_edited(cx);
        window.set_window_edited(self.window_edited);
    }
}

fn project_window_title(project: &Project, cx: &App) -> String {
    let mut title = String::new();

    for (index, worktree) in project.visible_worktrees(cx).enumerate() {
        let name = worktree.read(cx).root_name_str();
        if index > 0 {
            title.push_str(", ");
        }
        title.push_str(name);
    }

    if title.is_empty() {
        // Keep the default untitled-window text instead of showing a blank title.
        "empty project".to_string()
    } else {
        title
    }
}
