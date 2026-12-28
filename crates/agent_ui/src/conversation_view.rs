mod authentication;
mod connection;
mod conversation;
mod elicitation_requests;
mod errors;
mod events;
mod input;
mod load_errors;
mod markdown_rendering;
mod render;
mod server_state;
mod session_metadata;
mod session_notifications;
mod startup;
mod subagent_sessions;
mod thread_creation;
#[cfg(test)]
use crate::DEFAULT_THREAD_TITLE;
#[cfg(test)]
use crate::agent_diff::AgentDiff;
#[cfg(test)]
use acp_thread::{AgentConnection, ExistingSession};
#[cfg(test)]
use acp_thread::{ElicitationStore, LoadError, MaxOutputTokensError, ProtocolErrorInfo};
#[cfg(test)]
use agent::{NativeAgentServer, NoModelConfiguredError};
pub(crate) use conversation::*;
pub(crate) use errors::*;
#[cfg(test)]
use futures::FutureExt as _;
#[cfg(test)]
use language_model::{
    LanguageModelCompletionError, ProviderErrorCategory, ZED_CLOUD_PROVIDER_NAME,
};
pub(crate) use markdown_rendering::*;

use render::{loading_contents_spinner, native_available_skills, placeholder_text};
pub use server_state::*;
use session_metadata::{
    affects_thread_metadata, permission_option_for_action, resolve_outcome_from_selection,
    subagent_sessions_referenced_by_tool_calls,
};

use acp_thread::{
    AcpThread, AcpThreadEvent, AgentThreadEntry, AssistantMessage, AssistantMessageChunk,
    AuthRequired, ElicitationEntryId, ElicitationStatus, ForegroundActivity, MentionUri,
    PermissionOptionChoice, PermissionOptions, PermissionPattern, PermissionRequest,
    PermissionRequestId, RetryStatus, SelectedPermissionOutcome, ThreadStatus, ToolCall,
    ToolCallContent, ToolCallStatus,
};
use acp_thread::{Plan, PlanContent};
use action_log::{ActionLog, ActionLogTelemetry, DiffStats};
use agent::ThreadStore;
use agent_client_protocol::{schema::ProtocolVersion, v2::schema as acp_v2};

use agent_servers::AgentServer;
#[cfg(test)]
use agent_servers::AgentServerDelegate;
use agent_settings::{AgentProfileId, AgentSettings};
use anyhow::{Context as _, Result, anyhow};

#[cfg(feature = "audio")]
use audio::{Audio, Sound};
use buffer_diff::BufferDiff;
use client::zed_urls;
use collections::{HashMap, HashSet, IndexMap};
use editor::scroll::Autoscroll;
use editor::{
    Editor, EditorEvent, EditorMode, MultiBuffer, PathKey, SelectionEffects, SizingBehavior,
};
use file_icons::FileIcons;
use gpui::{
    Action, Animation, AnimationExt, App, ClickEvent, ClipboardItem, CursorStyle, ElementId, Empty,
    Entity, EventEmitter, FocusHandle, Focusable, Hsla, ListOffset, ListState, ObjectFit,
    ScrollHandle, SharedString, StyledText, Subscription, Task, TextRun, TextStyle, WeakEntity,
    Window, div, ease_in_out, img, linear_color_stop, linear_gradient, list, pulsating_between,
};
use language::{Buffer, Language};
use markdown::{
    CodeBlockRenderer, CopyButtonVisibility, Markdown, MarkdownElement, MarkdownFont, MarkdownStyle,
};
use project::{AgentId, AgentServerStore, Project, ProjectEntryId};

use crate::AgentThreadSource;
use crate::conversation_view::elicitation::ElicitationFormState;
use crate::system_notifications::NotificationTag;
use rope::Point;
use settings::{NotifyWhenAgentWaiting, Settings as _};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;
use std::{rc::Rc, time::Duration};
use terminal_view::terminal_panel::TerminalPanel;
use text::Anchor;
use ui::{
    Callout, CircularProgress, CommonAnimationExt, ContextMenu, ContextMenuEntry, CopyButton,
    DecoratedIcon, DiffStat, Disclosure, Divider, DividerColor, IconDecoration, IconDecorationKind,
    KeyBinding, PopoverMenu, PopoverMenuHandle, TintColor, Tooltip, WithScrollbar, prelude::*,
    right_click_menu,
};
use util::{
    ResultExt, debug_panic, defer,
    paths::{PathStyle, PathWithPosition},
    size::format_file_size,
    time::duration_alt_display,
};
use workspace::{CollaboratorId, MultiWorkspace, NewTerminal, PathList, Workspace};
use zed_actions::agent::{Chat, ToggleModelSelector};

use super::config_options::ConfigOptionsView;
use super::entry_view_state::EntryViewState;
use crate::ModeSelector;
use crate::ModelSelectorPopover;
use crate::agent_connection_store::{AgentConnectedState, AgentConnectionStore};
use crate::completion_provider::{AgentContextSelection, AvailableSkill};
use crate::entry_view_state::{EntryViewEvent, ViewEvent};
use crate::message_editor::{InputAttempt, MessageEditor, MessageEditorEvent};
use crate::profile_selector::{ProfileProvider, ProfileSelector};

use crate::thread_metadata_store::ThreadId;
use crate::{
    Agent, AgentDiffPane, AgentInitialContent, AgentPanel, AgentPanelEvent, AllowAlways, AllowOnce,
    AuthorizeToolCall, ClearMessageQueue, CycleFavoriteModels, CycleModeSelector,
    CycleThinkingEffort, EditFirstQueuedMessage, ExpandMessageEditor, Follow, KeepAll, NewThread,
    OpenAddContextMenu, OpenAgentDiff, RejectAll, RejectOnce, RemoveFirstQueuedMessage,
    ResetThreadToDefaults, SaveThreadAsDefaults, ScrollOutputLineDown, ScrollOutputLineUp,
    ScrollOutputPageDown, ScrollOutputPageUp, ScrollOutputToBottom, ScrollOutputToNextMessage,
    ScrollOutputToPreviousMessage, ScrollOutputToTop, SendImmediately, SendNextQueuedMessage,
    ToggleFastMode, ToggleProfileSelector, ToggleSteerFirstQueuedMessage, ToggleThinkingEffortMenu,
    ToggleThinkingMode, UndoLastReject,
};

const STOPWATCH_THRESHOLD: Duration = Duration::from_secs(30);
const TOKEN_THRESHOLD: u64 = 250;

pub(crate) const DRAFT_PROMPT_PERSIST_DEBOUNCE: Duration = Duration::from_millis(250);

pub(crate) mod elicitation;
mod message_queue;
mod subagent_card;
mod thread_search_bar;
mod thread_view;
pub use message_queue::*;
pub use thread_view::*;

pub(crate) struct RootThreadUpdated;

impl EventEmitter<RootThreadUpdated> for ConversationView {}

pub struct StateChange;

impl EventEmitter<StateChange> for ConversationView {}

pub enum AcpServerViewEvent {
    ActiveThreadChanged,
}

impl EventEmitter<AcpServerViewEvent> for ConversationView {}

pub struct ConversationView {
    agent: Rc<dyn AgentServer>,
    connection_store: Entity<AgentConnectionStore>,
    connection_key: Agent,
    agent_server_store: Entity<AgentServerStore>,
    workspace: WeakEntity<Workspace>,
    project: Entity<Project>,
    thread_store: Option<Entity<ThreadStore>>,
    pub(crate) thread_id: ThreadId,
    pub(crate) root_session_id: Option<acp_v2::SessionId>,
    server_state: ServerState,
    recovery: Option<ThreadRecovery>,
    saved_submissions: Vec<SavedSubmission>,
    pending_selections: Vec<AgentContextSelection>,
    focus_handle: FocusHandle,
    notification_tag: Option<NotificationTag>,
    notification_for_action: bool,
    notification_subscriptions: Vec<Subscription>,
    auth_task: Option<Task<()>>,
    loading_status: Option<SharedString>,
    /// When settings change, use this to see if the theme has changed (which
    /// causes mermaid diagrams to re-render).
    last_theme_id: Option<String>,
    draft_prompt_persist_task: Option<Task<()>>,
    /// Cache + worktree snapshot for resolving paths in markdown code spans.
    /// Shared with the child [`ThreadView`] when one is constructed.
    pub(crate) code_span_resolver: AgentCodeSpanResolver,
    request_elicitation_form_states: HashMap<ElicitationEntryId, ElicitationFormState>,
    _subscriptions: Vec<Subscription>,
}

#[cfg(test)]
pub(crate) mod tests;
