mod about;
mod appearance;
mod configuration;
mod initialization;
mod keymaps;
mod open_files;
mod panels;
mod project_actions;
mod startup_diagnostics;
mod window_actions;
mod workspace_setup;
#[cfg(test)]
use recent_projects::open_remote_project;
#[cfg(test)]
use theme_settings::ThemeSettings;
#[cfg(test)]
use workspace::CloseProject;

use about::open_about_window;
pub(crate) use appearance::*;
pub use configuration::*;
pub use initialization::*;
pub use keymaps::*;
use open_files::{open_bundled_file, open_local_file, open_settings_file};
use panels::{ensure_agent_panel_for_workspace, initialize_pane, initialize_panels};
pub use project_actions::*;
use startup_diagnostics::{
    init_global_config_error_notifications, notify_settings_errors, open_log_file,
    show_markdown_app_notification,
};
use window_actions::register_actions;
pub use workspace_setup::*;

mod app_menus;
pub mod edit_prediction_registry;

#[cfg(target_os = "macos")]
pub(crate) mod mac_only_instance;
mod migrate;

#[cfg(target_os = "macos")]
pub(crate) mod move_to_applications;
mod open_listener;
mod open_url_modal;
mod quick_action_bar;
pub mod remote_debug;
pub mod telemetry_log;

#[cfg(all(target_os = "macos", feature = "visual-tests"))]
pub mod visual_tests;

#[cfg(target_os = "windows")]
pub(crate) mod windows_only_instance;

use agent_ui::AgentDiffToolbar;
use anyhow::Context as _;
pub use app_menus::*;
use assets::Assets;

use breadcrumbs::Breadcrumbs;
use client::zed_urls;
use debugger_ui::debugger_panel::DebugPanel;
use editor::{Editor, MultiBuffer};
use feature_flags::{FeatureFlagAppExt as _, PanicFeatureFlag};
use fs::Fs;
use futures::FutureExt as _;
use futures::{StreamExt, channel::mpsc, select_biased};
use git_ui::branch_diff::BranchDiffToolbar;
use git_ui::commit_view::CommitViewToolbar;
use git_ui::git_panel::GitPanel;
use git_ui::project_diff::ProjectDiffToolbar;
use git_ui::solo_diff_view::{SoloDiffGitToolbar, SoloDiffStyleToolbar};
use git_ui::staged_diff::StagedDiffToolbar;
use git_ui::unstaged_diff::UnstagedDiffToolbar;
use git_ui_core::file_diff_view::FileDiffStyleToolbar;
use gpui::{
    Action, App, AppContext as _, AsyncWindowContext, ClipboardItem, Context, DismissEvent, Entity,
    FocusHandle, Focusable, Image, ImageFormat, KeyBinding, ParentElement, PathPromptOptions,
    PromptLevel, ReadGlobal, SharedString, Size, Task, TaskExt, TitlebarOptions, WeakEntity,
    Window, WindowBounds, WindowKind, WindowOptions, actions, img, point, px,
};
use image_viewer::ImageInfo;
use language_onboarding::BasedPyrightBanner;
use language_tools::lsp_button::{self, LspButton};
use language_tools::lsp_log_view::LspLogToolbarItemView;
use migrate::{MigrationBanner, MigrationEvent, MigrationNotification, MigrationType};
use migrator::migrate_keymap;
use onboarding::multibuffer_hint::MultibufferHint;
pub use open_listener::*;
use outline_panel::OutlinePanel;
use project::{DirectoryLister, DisableAiSettings, ProjectItem};
use project_panel::ProjectPanel;
use quick_action_bar::QuickActionBar;
use release_channel::{AppCommitSha, AppVersion, ReleaseChannel};
use search::project_search::ProjectSearchBar;
use settings::{
    BaseKeymap, DEFAULT_KEYMAP_PATH, DefaultOpenBehavior, HELIX_KEYMAP_PATH, KeybindSource,
    KeymapFile, KeymapFileLoadResult, SPECIFIC_OVERRIDES_KEYMAP_PATH, Settings, SettingsStore,
    VIM_KEYMAP_PATH,
};
use sidebar::Sidebar;

#[cfg(debug_assertions)]
use workspace::workspace_error::{ErrorAction, ErrorSeverity, WorkspaceError};

use std::sync::Arc;
use terminal_view::terminal_panel::TerminalPanel;
use theme::ActiveTheme;
use ui::{Navigable, NavigableEntry, PopoverMenuHandle, TintColor, prelude::*};
use util::markdown::MarkdownString;
use util::{ResultExt, asset_str};
use uuid::Uuid;
use vim_mode_setting::VimModeSetting;
use workspace::notifications::{NotificationId, dismiss_app_notification, show_app_notification};

use workspace::Pane;
use workspace::{
    AppState, MultiWorkspace, OpenLog, OpenPathPromptMode, Panel, Workspace, WorkspaceSettings,
    notifications::simple_message_notification::MessageNotification,
};
use workspace::{CloseWindow, RestoreBanner, with_active_or_new_workspace};
use zed_actions::{
    About, GetMerch, OpenAccountSettings, OpenBrowser, OpenDocs, OpenServerSettings,
    OpenSettingsFile, OpenStatusPage, OpenZedUrl, Quit,
};

const DOCS_URL: &str = "https://zed.dev/docs/";
const STATUS_URL: &str = "https://status.zed.dev";
const MERCH_URL: &str = "https://merch.zed.dev/";

pub struct CrashHandler(pub Arc<crashes::Client>);

impl gpui::Global for CrashHandler {}

actions!(
    zed,
    [
        /// Hides the application window.
        Hide,
        /// Hides all other application windows.
        HideOthers,
        /// Minimizes the current window.
        Minimize,
        /// Opens the default settings file.
        OpenDefaultSettings,
        /// Opens project-specific settings file.
        OpenProjectSettingsFile,
        /// Opens the tasks panel.
        OpenTasks,
        /// Opens debug tasks configuration.
        OpenDebugTasks,
        /// Shows the default semantic token rules (read-only).
        ShowDefaultSemanticTokenRules,
        /// Shows all hidden windows.
        ShowAll,
        /// Toggles fullscreen mode.
        ToggleFullScreen,
        /// Zooms the window.
        Zoom,
        /// Triggers a test panic for debugging.
        TestPanic,
        /// Triggers a hard crash for debugging.
        TestCrash,
    ]
);

actions!(
    dev,
    [
        /// Opens a prompt to enter a URL to open.
        OpenUrlPrompt,
        /// Dumps the current accessibility tree (the last update sent to the
        /// platform adapter) to a new buffer as JSON, for debugging what is
        /// exposed to assistive technology.
        DumpAccessibilityTree,
        /// Copies the current accessibility tree to the clipboard as JSON,
        /// without opening a buffer. See [`DumpAccessibilityTree`].
        CopyAccessibilityTree,
    ]
);

/// Serializes the window's most recent accessibility tree to JSON for the
/// `dev: dump/copy accessibility tree` actions, falling back to a friendly
/// placeholder when no tree has been built yet.
fn accessibility_tree_dump(window: &Window) -> String {
    window.debug_a11y_tree_json().unwrap_or_else(|| {
        "No accessibility tree has been built yet. The tree is only \
         produced once assistive technology (e.g. a screen reader) is \
         active for this window."
            .to_string()
    })
}

#[cfg(debug_assertions)]
actions!(
    dev,
    [
        /// Show an error on the workspace level.
        ShowWorkspaceError
    ]
);

#[cfg(test)]
mod tests;
