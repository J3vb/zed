mod construction;
mod controls;
mod fields;
mod file_header;
mod files;
mod initialization;
mod items;
mod navbar;
mod navigation;
mod open_settings;
mod page_content;
mod page_items;
mod page_view;
mod project_settings;
mod settings_search;
mod subpages;
#[cfg(test)]
use gpui::point;
#[cfg(test)]
use zed_actions::{AGENT_SKILLS_SETTINGS_PATH, OpenSettingsAt, OpenSettingsAtTarget};

use controls::{
    render_dropdown, render_editable_number_field, render_font_picker, render_icon_theme_picker,
    render_picker_trigger_button, render_text_field, render_theme_picker, render_toggle_button,
};
use fields::{
    AnySettingField, FocusFile, NonFocusableHandle, SettingField, SettingFieldRenderer,
    SettingsFieldMetadata, UnimplementedSettingField,
};
pub use initialization::*;
use items::{
    ActionLink, DynamicItem, PROJECT, SERVER, SettingItem, SettingsUiFile, SubPageLink,
    SubPageType, USER, all_language_names, render_settings_item, render_settings_item_layout,
    render_settings_item_link,
};
pub use open_settings::*;
use page_items::{SettingsPage, SettingsPageItem};
pub(crate) use project_settings::*;

mod components;
mod embedded;
mod page_data;
pub mod pages;

use agent_skills::SkillIndex;
use cloud_api_types::OrganizationConfiguration;
use editor::{Editor, EditorEvent};
use fuzzy::StringMatchCandidate;
use gpui::{
    Action, App, Div, Entity, FocusHandle, Focusable, Global, KeyContext, ListState,
    ReadGlobal as _, Role, ScrollHandle, Stateful, Subscription, Task, UniformListScrollHandle,
    WeakEntity, Window, WindowHandle, actions, div, prelude::*, px, uniform_list,
};

use language::Buffer;
use platform_title_bar::PlatformTitleBar;
use project::{Project, ProjectPath, WorktreeId};
use schemars::JsonSchema;
use serde::Deserialize;
use settings::{Settings, SettingsContent, SettingsStore};
use std::{
    any::{Any, TypeId, type_name},
    cell::RefCell,
    collections::{HashMap, HashSet},
    ops::Range,
    path::PathBuf,
    rc::Rc,
    sync::{Arc, LazyLock, RwLock},
};
use theme_settings::ThemeSettings;
use ui::{Divider, KeyBinding, KeybindingHint, Tooltip, TreeViewItem, WithScrollbar, prelude::*};

use util::ResultExt as _;
use workspace::{AppState, MultiWorkspace, Workspace};

pub use embedded::embed_in_workspace;

use crate::components::SettingsSectionHeader;
use crate::pages::{CustomAgentForm, LlmProviderForm, McpServerForm};

const NAVBAR_CONTAINER_TAB_INDEX: isize = 0;
const NAVBAR_GROUP_TAB_INDEX: isize = 1;

const HEADER_CONTAINER_TAB_INDEX: isize = 2;
const HEADER_GROUP_TAB_INDEX: isize = 3;

const CONTENT_CONTAINER_TAB_INDEX: isize = 4;
const CONTENT_GROUP_TAB_INDEX: isize = 5;

const SIDEBAR_WIDTH: Pixels = px(226.);
const CONTENT_MIN_WIDTH: Pixels = px(400.);

actions!(
    settings_editor,
    [
        /// Minimizes the settings UI window.
        Minimize,
        /// Toggles focus between the navbar and the main content.
        ToggleFocusNav,
        /// Expands the navigation entry.
        ExpandNavEntry,
        /// Collapses the navigation entry.
        CollapseNavEntry,
        /// Focuses the next file in the file list.
        FocusNextFile,
        /// Focuses the previous file in the file list.
        FocusPreviousFile,
        /// Opens an editor for the current file
        OpenCurrentFile,
        /// Focuses the previous root navigation entry.
        FocusPreviousRootNavEntry,
        /// Focuses the next root navigation entry.
        FocusNextRootNavEntry,
        /// Focuses the first navigation entry.
        FocusFirstNavEntry,
        /// Focuses the last navigation entry.
        FocusLastNavEntry,
        /// Focuses and opens the next navigation entry without moving focus to content.
        FocusNextNavEntry,
        /// Focuses and opens the previous navigation entry without moving focus to content.
        FocusPreviousNavEntry
    ]
);

/// The current sub page path that is selected.
/// If this is empty the selected page is rendered,
/// otherwise the last sub page gets rendered.
///
/// Global so that `pick` and `write` callbacks can access it
/// and use it to dynamically render sub pages (e.g. for language settings)
static ACTIVE_LANGUAGE: LazyLock<RwLock<Option<SharedString>>> =
    LazyLock::new(|| RwLock::new(Option::None));

fn active_language() -> Option<SharedString> {
    ACTIVE_LANGUAGE
        .read()
        .ok()
        .and_then(|language| language.clone())
}

fn active_language_mut() -> Option<std::sync::RwLockWriteGuard<'static, Option<SharedString>>> {
    ACTIVE_LANGUAGE.write().ok()
}

pub struct SettingsWindow {
    title_bar: Option<Entity<PlatformTitleBar>>,
    embedded_in: Option<WeakEntity<MultiWorkspace>>,
    original_window: Option<WindowHandle<MultiWorkspace>>,
    files: Vec<(SettingsUiFile, FocusHandle)>,
    worktree_root_dirs: HashMap<WorktreeId, String>,
    current_file: SettingsUiFile,
    pages: Vec<SettingsPage>,
    sub_page_stack: Vec<SubPage>,
    opening_link: bool,
    search_bar: Entity<Editor>,
    search_task: Option<Task<()>>,
    /// Cached settings file buffers to avoid repeated disk I/O on each settings change
    project_setting_file_buffers: HashMap<ProjectPath, Entity<Buffer>>,
    /// Index into navbar_entries
    navbar_entry: usize,
    navbar_entries: Vec<NavBarEntry>,
    navbar_scroll_handle: UniformListScrollHandle,
    /// [page_index][page_item_index] will be false
    /// when the item is filtered out either by searches
    /// or by the current file
    navbar_focus_subscriptions: Vec<gpui::Subscription>,
    filter_table: Vec<Vec<bool>>,
    has_query: bool,
    content_handles: Vec<Vec<Entity<NonFocusableHandle>>>,
    focus_handle: FocusHandle,
    navbar_focus_handle: Entity<NonFocusableHandle>,
    content_focus_handle: Entity<NonFocusableHandle>,
    files_focus_handle: FocusHandle,
    search_index: Option<Arc<SearchIndex>>,
    list_state: ListState,
    bottom_spacer_height: Pixels,
    shown_errors: HashSet<String>,
    pub(crate) hidden_deleted_skills: HashSet<crate::pages::DeletedSkill>,
    pub(crate) regex_validation_error: Option<String>,
    pub(crate) sandbox_host_validation_error: Option<String>,
    last_copied_link_path: Option<&'static str>,
    /// Cached configuration views per provider, created lazily.
    pub(crate) provider_configuration_views:
        HashMap<language_model::LanguageModelProviderId, gpui::AnyView>,
    /// The provider whose configuration sub-page is currently open, if any.
    pub(crate) configuring_provider: Option<language_model::LanguageModelProviderId>,
    /// Directory path of the skill whose share link was most recently copied,
    /// used to show a transient "copied" checkmark on its share button.
    pub(crate) last_copied_skill_directory_path: Option<PathBuf>,
    /// State for the active "add OpenAI/Anthropic-compatible provider" form sub-page, if open.
    pub(crate) llm_provider_form: Option<LlmProviderForm>,
    /// Stable focus handle for the LLM "Add Provider" button, so it can show a
    /// focus ring when the page auto-focuses it on open (which happens via mouse,
    /// where `focus_visible` styling would otherwise be suppressed).
    pub(crate) llm_provider_add_focus_handle: FocusHandle,
    /// State for the active "add/edit custom MCP server" form sub-page, if open.
    pub(crate) mcp_server_form: Option<McpServerForm>,
    /// Stable focus handle for the MCP "Add Server" button, so it can show a
    /// focus ring when the page auto-focuses it on open (which happens via mouse,
    /// where `focus_visible` styling would otherwise be suppressed).
    pub(crate) mcp_add_server_focus_handle: FocusHandle,
    /// State for the active "add/edit custom external agent" form sub-page, if open.
    pub(crate) custom_agent_form: Option<CustomAgentForm>,
    /// Stable focus handle for the external agents "Add Agent" button, so it can
    /// show a focus ring when the page auto-focuses it on open (which happens via
    /// mouse, where `focus_visible` styling would otherwise be suppressed).
    pub(crate) external_agent_add_focus_handle: FocusHandle,
    skill_creator_page: Option<(Entity<pages::SkillCreatorPage>, Subscription)>,
}

struct SearchDocument {
    id: usize,
    words: Vec<String>,
}

struct SearchIndex {
    documents: Vec<SearchDocument>,
    fuzzy_match_candidates: Arc<Vec<StringMatchCandidate>>,
    key_lut: Vec<SearchKeyLUTEntry>,
}

struct SearchKeyLUTEntry {
    page_index: usize,
    header_index: usize,
    item_index: usize,
    json_path: Option<&'static str>,
}

struct SubPage {
    link: SubPageLink,
    section_header: SharedString,
    scroll_handle: ScrollHandle,
}

impl SubPage {
    fn new(link: SubPageLink, section_header: SharedString) -> Self {
        if link.r#type == SubPageType::Language
            && let Some(mut active_language_global) = active_language_mut()
        {
            active_language_global.replace(link.title.clone());
        }

        SubPage {
            link,
            section_header,
            scroll_handle: ScrollHandle::new(),
        }
    }
}

impl Drop for SubPage {
    fn drop(&mut self) {
        if self.link.r#type == SubPageType::Language
            && let Some(mut active_language_global) = active_language_mut()
            && active_language_global
                .as_ref()
                .is_some_and(|language_name| language_name == &self.link.title)
        {
            active_language_global.take();
        }
    }
}

#[derive(Debug)]
struct NavBarEntry {
    title: &'static str,
    is_root: bool,
    expanded: bool,
    page_index: usize,
    item_index: Option<usize>,
    focus_handle: FocusHandle,
}

impl SettingsWindow {
    pub(crate) fn active_project(&self, cx: &App) -> Option<Entity<Project>> {
        if let Some(multi_workspace) = &self.embedded_in {
            let workspace = multi_workspace.upgrade()?.read(cx).workspace().clone();
            return Some(workspace.read(cx).project().clone());
        }
        let original_window = self.original_window.as_ref()?;
        let multi_workspace = original_window.read(cx).ok()?;
        Some(multi_workspace.workspace().read(cx).project().clone())
    }

    fn focus_file_at_index(&mut self, index: usize, window: &mut Window, cx: &mut App) {
        if let Some((_, handle)) = self.files.get(index) {
            handle.focus(window, cx);
        }
    }

    fn focused_file_index(&self, window: &Window, cx: &Context<Self>) -> usize {
        if self.files_focus_handle.contains_focused(window, cx)
            && let Some(index) = self
                .files
                .iter()
                .position(|(_, handle)| handle.is_focused(window))
        {
            return index;
        }
        if let Some(current_file_index) = self
            .files
            .iter()
            .position(|(file, _)| file == &self.current_file)
        {
            return current_file_index;
        }
        0
    }

    fn focus_handle_for_content_element(
        &self,
        actual_item_index: usize,
        cx: &Context<Self>,
    ) -> FocusHandle {
        let page_index = self.current_page_index();
        self.content_handles[page_index][actual_item_index].focus_handle(cx)
    }

    fn focused_nav_entry(&self, window: &Window, cx: &App) -> Option<usize> {
        if !self
            .navbar_focus_handle
            .focus_handle(cx)
            .contains_focused(window, cx)
        {
            return None;
        }
        for (index, entry) in self.navbar_entries.iter().enumerate() {
            if entry.focus_handle.is_focused(window) {
                return Some(index);
            }
        }
        None
    }

    fn root_entry_containing(&self, nav_entry_index: usize) -> usize {
        let mut index = Some(nav_entry_index);
        while let Some(prev_index) = index
            && !self.navbar_entries[prev_index].is_root
        {
            index = prev_index.checked_sub(1);
        }
        return index.expect("No root entry found");
    }
}

#[cfg(test)]
mod personal_network_tests;

#[cfg(test)]
pub mod test;

#[cfg(test)]
mod project_settings_update_tests;
