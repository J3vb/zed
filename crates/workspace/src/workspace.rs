mod accessors;
mod action_handlers;
mod active_call;
mod app_state;
mod channels;
mod close;
mod collaboration;
mod construction;
mod database;
mod decorations;
mod dock_state;
mod dock_visibility;
mod edit_actions;
mod focus;
mod follower_updates;
mod following;
mod item_registry;
mod items;
mod leader_updates;
mod links;
mod local_workspace;
mod modal_actions;
mod move_items;
mod navigation;
mod navigation_history;
mod new_workspace;
mod open_file;
mod open_project_paths;
mod open_window;
mod opening;
mod pane_events;
mod pane_items;
mod pane_layout;
mod pane_navigation;
mod panels;
mod panes;
mod path_prompts;
mod project_items;
mod providers;
mod remote_projects;
mod render;
mod restore;
mod restore_session;
mod screen_sharing;
mod serialization;
mod toasts;
mod window_activation;
mod window_close;
mod window_geometry;
mod window_title;
mod workspace_actions;
mod workspace_search;
mod worktrees;
pub use active_call::*;
pub use app_state::{AppState, init};
pub use channels::*;
pub use collaboration::*;
pub use database::*;
pub use decorations::*;
#[cfg(test)]
use fs::Fs;
#[cfg(test)]
use futures::FutureExt;
#[cfg(test)]
use gpui::{ResizeEdge, Tiling, actions, point, size};
#[cfg(test)]
use itertools::Itertools;
#[cfg(test)]
use project::PathChange;
#[cfg(test)]
use std::any::TypeId;
#[cfg(test)]
use util::TryFutureExt;

use dock_visibility::{
    adjust_active_dock_size_by_px, adjust_open_docks_size_by_px, load_legacy_panel_size,
    px_with_ui_font_fallback,
};
use edit_actions::DelayedDebouncedEditAction;
use focus::{ActivateInDirectionTarget, RegionFocusHandles};
pub use item_registry::*;
pub use move_items::*;
pub use new_workspace::*;
use open_window::{PendingWorkspaceItems, open_items, open_workspace_window};
pub use opening::*;
pub use path_prompts::*;
pub use providers::*;
pub use remote_projects::*;
use render::DraggedDock;
pub use restore_session::*;
pub use toasts::*;
pub use window_activation::*;
pub use window_close::*;
use window_geometry::window_bounds_env_override;
pub use workspace_actions::*;
pub use workspace_search::*;

pub mod active_file_name;
pub mod dock;
mod full_area;
pub mod history_manager;
pub mod invalid_item_view;
pub mod item;
mod modal_layer;
mod multi_workspace;

#[cfg(test)]
mod multi_workspace_tests;
pub mod notifications;
pub mod pane;
pub mod pane_group;
pub mod path_list {
    pub use util::path_list::{PathList, SerializedPathList};
}

pub mod path_link;
mod persistence;
pub mod searchable;
pub mod security_modal;
pub mod shared_screen;
pub mod shutdown;
pub use shared_screen::SharedScreen;
pub mod focus_follows_mouse;
mod status_bar;
pub mod tasks;
mod theme_preview;
mod toast_layer;
mod toolbar;
pub mod welcome;
pub mod workspace_error;
mod workspace_settings;

pub use dock::Panel;
pub use multi_workspace::{
    CloseWorkspaceSidebar, DraggedSidebar, FocusWorkspaceSidebar, MoveProjectDown,
    MoveProjectToNewWindow, MoveProjectUp, MultiWorkspace, MultiWorkspaceEvent, NewThread,
    NextProject, NextThread, PreviousProject, PreviousThread, ProjectGroup, ProjectGroupKey,
    RemovalIntent, SerializedProjectGroupState, Sidebar, SidebarEvent, SidebarHandle,
    SidebarRenderState, SidebarSide, ToggleWorkspaceSidebar, sidebar_side_context_menu,
};
pub use path_list::{PathList, SerializedPathList};
pub use remote::RemoteConnectionIdentity;
pub use toast_layer::{ToastAction, ToastLayer, ToastView};

use anyhow::{Context as _, Result, anyhow};
use client::{
    Client, UserStore,
    proto::{self, PeerId},
};
use collections::{HashMap, HashSet};
use dock::{Dock, DockPosition, PanelButtons, PanelHandle, RESIZE_HANDLE_SIZE};
use futures::{
    StreamExt,
    channel::mpsc::{self, UnboundedReceiver, UnboundedSender},
    future::Shared,
};
use gpui::{
    Action, AnyView, AnyWeakView, App, AppContext, AsyncApp, AsyncWindowContext, Bounds, Context,
    Entity, EntityId, EventEmitter, FocusHandle, Focusable, Global, Keystroke, PathPromptOptions,
    Point, Subscription, Task, TaskExt, WeakEntity, WindowBounds, WindowHandle, WindowOptions,
};
pub use history_manager::*;
use invalid_item_view::InvalidItemView;
pub use item::{
    FollowableItem, FollowableItemHandle, Item, ItemHandle, ItemSettings, PreviewTabsSettings,
    ProjectItem, SerializableItem, SerializableItemHandle, WeakItemHandle,
};
use language::LanguageRegistry;
use managed_resources::ResourcePermission;
use managed_resources::{ManagedResourceStore, ResourcePermissions, StateUpdated};
pub use modal_layer::*;
use notifications::{
    DetachAndPromptErr, Notifications, dismiss_app_notification,
    simple_message_notification::MessageNotification,
};
pub use pane::*;
pub use pane_group::{
    ActivePaneDecorator, HANDLE_HITBOX_SIZE, Member, PaneAxis, PaneGroup, PaneRenderContext,
    SplitDirection,
};
pub use persistence::{
    RecentWorkspace, WorkspaceDb, dedupe_recent_workspaces, delete_unloaded_items,
    model::{
        DockData, DockStructure, ItemId, MultiWorkspaceState, SerializedMultiWorkspace,
        SerializedProjectGroup, SerializedWorkspaceLocation, SessionWorkspace,
    },
    read_serialized_multi_workspaces,
};
use persistence::{SerializedWindowBounds, model::SerializedWorkspace};
use postage::stream::Stream;
use project::{
    DirectoryLister, Project, ProjectHost, ProjectPath, ResolvedPath, Worktree, WorktreeId,
    debugger::breakpoint_store::BreakpointStoreEvent,
    git_store::{GitStoreEvent, RepositoryEvent},
    project_settings::ProjectSettings,
    toolchain_store::ToolchainStoreEvent,
    trusted_worktrees::{TrustedWorktrees, TrustedWorktreesEvent},
};
use remote::RemoteConnectionOptions;
use session::AppSession;
use settings::{DefaultOpenBehavior, Settings, SettingsStore};

use status_bar::StatusBar;
pub use status_bar::{HideStatusItem, StatusItemView, add_hide_button_entry};
use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    collections::VecDeque,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{Arc, atomic::AtomicUsize},
    time::Duration,
};
use theme::SystemAppearance;
pub use toolbar::{
    PaneSearchBarCallbacks, Toolbar, ToolbarItemEvent, ToolbarItemLocation, ToolbarItemView,
};
pub use ui;
use ui::{Window, prelude::*};
use util::{
    ResultExt,
    paths::{PathStyle, SanitizedPath},
    rel_path::RelPath,
};
use uuid::Uuid;
pub use workspace_settings::{
    AccessibleMode, AutosaveSetting, BottomDockLayout, EncodingDisplayOptions, FocusFollowsMouse,
    RestoreOnStartupBehavior, StatusBarSettings, TabBarSettings, WorkspaceSettings,
    closing_last_window_quits_app, observe_accessible_mode,
};

use crate::notifications::NotificationId;
use crate::persistence::{
    SerializedAxis,
    model::{SerializedItem, SerializedPane, SerializedPaneGroup, add_saved_rows},
};

pub const SERIALIZATION_THROTTLE_TIME: Duration = Duration::from_millis(200);
pub const MAX_RECENT_SELECTIONS: usize = 20;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CloseIntent {
    /// Quit the program entirely.
    Quit,
    /// Close a window.
    CloseWindow,
    /// Replace the workspace in an existing window.
    ReplaceWindow,
}

/// Tracks worktree creation progress for the workspace.
/// Read by the title bar to show a loading indicator on the worktree button.
#[derive(Default)]
pub struct ActiveWorktreeCreation {
    pub label: Option<SharedString>,
    pub is_switch: bool,
}

/// Captured workspace state used when switching between worktrees.
/// Stores the layout and open files so they can be restored in the new workspace.
pub struct PreviousWorkspaceState {
    pub dock_structure: DockStructure,
    pub open_file_paths: Vec<PathBuf>,
    pub active_file_path: Option<PathBuf>,
    pub focused_dock: Option<DockPosition>,
}

pub enum Event {
    PaneAdded(Entity<Pane>),
    PaneRemoved,
    ItemAdded {
        item: Box<dyn ItemHandle>,
    },
    ActiveItemChanged,
    ItemRemoved {
        item_id: EntityId,
    },
    UserSavedItem {
        pane: WeakEntity<Pane>,
        item: Box<dyn WeakItemHandle>,
        save_intent: SaveIntent,
    },
    WorkspaceCreated(WeakEntity<Workspace>),
    OpenBundledFile {
        text: Cow<'static, str>,
        title: &'static str,
        language: &'static str,
    },
    ZoomChanged,
    ModalOpened,
    Activate,
    PanelAdded(AnyView),
    WorktreeCreationChanged,
}

#[derive(Default)]
struct DispatchingKeystrokes {
    dispatched: HashSet<Vec<Keystroke>>,
    queue: VecDeque<Keystroke>,
    task: Option<Shared<Task<()>>>,
}

/// Collects everything project-related for a certain window opened.
/// In some way, is a counterpart of a window, as the [`WindowHandle`] could be downcast into `Workspace`.
///
/// A `Workspace` usually consists of 1 or more projects, a central pane group, 3 docks and a status bar.
/// The `Workspace` owns everybody's state and serves as a default, "global context",
/// that can be used to register a global action to be triggered from any place in the window.
pub struct Workspace {
    weak_self: WeakEntity<Self>,
    workspace_actions: Vec<Box<dyn Fn(Div, &Workspace, &mut Window, &mut Context<Self>) -> Div>>,
    zoomed: Option<AnyWeakView>,
    previous_dock_drag_coordinates: Option<Point<Pixels>>,
    zoomed_position: Option<DockPosition>,
    full_area: Option<full_area::FullArea>,
    maximized_pane: Option<WeakEntity<Pane>>,
    center: PaneGroup,
    left_dock: Entity<Dock>,
    bottom_dock: Entity<Dock>,
    right_dock: Entity<Dock>,
    panes: Vec<Entity<Pane>>,
    panes_by_item: HashMap<EntityId, WeakEntity<Pane>>,
    active_pane: Entity<Pane>,
    last_active_center_pane: Option<WeakEntity<Pane>>,
    last_active_view_id: Option<proto::ViewId>,
    status_bar: Entity<StatusBar>,
    pub(crate) modal_layer: Entity<ModalLayer>,
    toast_layer: Entity<ToastLayer>,
    titlebar_item: Option<AnyView>,
    window_tabs_item: Option<AnyView>,
    titlebar_focus_handle: FocusHandle,
    region_focus_handles: RegionFocusHandles,
    notifications: Notifications,
    suppressed_notifications: HashSet<NotificationId>,
    project: Entity<Project>,
    follower_states: HashMap<CollaboratorId, FollowerState>,
    last_leaders_by_pane: HashMap<WeakEntity<Pane>, CollaboratorId>,
    auto_watch: AutoWatch,
    window_edited: bool,
    last_window_title: Option<String>,
    /// The `(window_title_format, window_title_separator)` pair last applied to
    /// the window, used to skip title recomputation when unrelated settings
    /// change.
    last_window_title_settings: Option<(String, String)>,
    dirty_items: HashMap<EntityId, Subscription>,
    active_call: Option<(GlobalAnyActiveCall, Vec<Subscription>)>,
    leader_updates_tx: mpsc::UnboundedSender<(PeerId, proto::UpdateFollowers)>,
    database_id: Option<WorkspaceId>,
    app_state: Arc<AppState>,
    dispatching_keystrokes: Rc<RefCell<DispatchingKeystrokes>>,
    _subscriptions: Vec<Subscription>,
    _apply_leader_updates: Task<Result<()>>,
    _observe_current_user: Task<Result<()>>,
    _schedule_serialize_workspace: Option<Task<()>>,
    _serialize_workspace_task: Option<Task<()>>,
    worktree_trust_prompt_check: Option<Task<()>>,
    _schedule_serialize_ssh_paths: Option<Task<()>>,
    pane_history_timestamp: Arc<AtomicUsize>,
    bounds: Bounds<Pixels>,
    pub centered_layout: bool,
    bounds_save_task_queued: Option<Task<()>>,
    on_prompt_for_new_path: Option<PromptForNewPath>,
    on_prompt_for_open_path: Option<PromptForOpenPath>,
    terminal_provider: Option<Box<dyn TerminalProvider>>,
    debugger_provider: Option<Arc<dyn DebuggerProvider>>,
    serializable_items_tx: UnboundedSender<Box<dyn SerializableItemHandle>>,
    _items_serializer: Task<Result<()>>,
    session_id: Option<String>,
    scheduled_tasks: Vec<Task<()>>,
    last_open_dock_positions: Vec<DockPosition>,
    removing: bool,
    open_in_dev_container: bool,
    _dev_container_task: Option<Task<Result<()>>>,
    _panels_task: Option<Task<Result<()>>>,
    sidebar_focus_handle: Option<FocusHandle>,
    multi_workspace: Option<WeakEntity<MultiWorkspace>>,
    /// Shared with the parent `MultiWorkspace` and any sibling workspaces: holds
    /// the id of the single workspace currently presented in this OS window.
    /// `MultiWorkspace` is the only writer; workspaces only read it to decide
    /// whether they may write the shared window's title and edited indicator. We
    /// use this instead of going through the `multi_workspace` field to avoid
    /// reading it as we might end up in a double lease otherwise.
    active_workspace_id: Option<Rc<Cell<EntityId>>>,
    active_worktree_creation: ActiveWorktreeCreation,
    deferred_save_items: Vec<Box<dyn WeakItemHandle>>,
    persisted_recent_navigation_history: Vec<PathBuf>,
    last_active_project_path: Option<ProjectPath>,
    restoring_workspace: Rc<Cell<bool>>,
    restoring_from: Rc<RefCell<Option<SerializedWorkspace>>>,
    keeps_saved_state_while_restoring: bool,
}

impl EventEmitter<Event> for Workspace {}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OpenMode {
    /// Open the workspace in a new window.
    NewWindow,
    /// Add to the window's multi workspace without activating it (used during deserialization).
    Add,
    /// Add to the window's multi workspace and activate it.
    #[default]
    Activate,
}

#[cfg(test)]
mod tests;
