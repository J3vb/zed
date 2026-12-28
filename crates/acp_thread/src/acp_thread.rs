mod activity;
mod block_rendering;
mod cancellation;
mod compaction_updates;
mod content_blocks;
mod elicitation_requests;
mod elicitation_store;
mod entries;
mod events;
mod file_access;
mod message_content;
mod message_insertion;
mod message_updates;
mod messages;
mod metadata;
mod permission_types;
mod permissions;
mod plan;
mod rewind;
mod session;
mod session_state;
mod session_updates;
mod streaming;
mod submissions;
mod terminal_control;
mod tool_calls;
mod tool_content;
mod tool_dispatch;
mod tool_locations;
mod tool_updates;
mod turns;
mod usage;
#[cfg(test)]
use agent_client_protocol::schema::MaybeUndefined;
#[cfg(test)]
use agent_settings::AgentSettings;
#[cfg(test)]
use language::ToPoint;
#[cfg(test)]
use settings::Settings;
#[cfg(test)]
use util::markdown::MarkdownEscaped;

use block_rendering::{TextResourceRenderMode, text_resource_render_mode};
pub use content_blocks::*;
pub use elicitation_store::*;
pub use entries::*;
pub use events::*;
pub use message_content::*;
pub use messages::*;
pub use metadata::*;
pub use permission_types::*;
pub use plan::*;
use streaming::{IdleSleepPrevention, StreamingTextBuffer, StreamingTextTarget};
pub use tool_calls::*;
pub use tool_content::*;
pub use usage::*;

pub mod auth_methods;
pub mod commands;
pub mod compaction;
pub mod config_options;
mod connection;
pub mod content;
mod cursors;
mod diff;
pub mod elicitation;
mod mention;
pub mod notices;
pub mod prompt_capabilities;
pub mod subagents;
mod submission;
mod terminal;
pub use ::terminal::HeadlessTerminal;
use action_log::ActionLog;
use agent_client_protocol::{v1::schema as acp_v1, v2::schema as acp_v2};
use anyhow::{Context as _, Result, anyhow};
use collections::IndexMap;
pub use connection::*;
pub use diff::*;

#[cfg(any(test, feature = "test-support"))]
use futures::future::BoxFuture;
use futures::{FutureExt, channel::oneshot};
use gpui::{AppContext, AsyncApp, Context, Entity, SharedString, Subscription, Task, WeakEntity};
use language::{Buffer, BufferSnapshot, LanguageRegistry};
use markdown::{Markdown, MarkdownOptions};
pub use mention::*;
use project::Project;
use serde::{Deserialize, Serialize};
use settings::SettingsStore;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};
use std::{path::PathBuf, sync::Arc};
pub use submission::*;
use task::{Shell, ShellBuilder};
pub use terminal::*;
use ui::App;
use util::path_list::PathList;
use util::{ResultExt, paths::PathStyle};
use uuid::Uuid;

pub struct AcpThread {
    session_info: AgentSessionInfo,
    parent_session_id: Option<acp_v2::SessionId>,
    /// Child sessions this session owns, such as subagents, in registration order.
    subagents: IndexMap<acp_v2::SessionId, Entity<AcpThread>>,
    /// Set when this session is an ACP subagent announced by its parent.
    subagent_association: Option<subagents::SubagentAssociation>,
    provisional_title: Option<SharedString>,
    entries: Vec<AgentThreadEntry>,
    cursors: cursors::SessionCursors,
    last_rewind: Option<acp_v2::CursorId>,
    // Notices stay with the live session, but never enter conversation history or exports.
    notices: Vec<(usize, acp_v2::Notice)>,
    next_notice_id: usize,
    elicitations: ElicitationStore,
    permission_requests: IndexMap<PermissionRequestId, PermissionRequest>,
    plans: HashMap<PlanIdentity, Plan>,
    visible_plan: Option<PlanIdentity>,
    plan_change_count: u64,
    project: Entity<Project>,
    action_log: Entity<ActionLog>,
    shared_buffers: HashMap<Entity<Buffer>, BufferSnapshot>,
    turn_id: u32,
    running_turn: Option<RunningTurn>,
    connection: Rc<dyn AgentConnection>,
    submissions: SessionSubmissions,
    activity: SessionActivity,
    received_session_state: bool,
    /// Each idle state a subagent reported, with how many entries it had then. The subagent
    /// reports one state for all its work, so this is what shows the outcome of an earlier
    /// message to it after it has received later ones.
    subagent_outcomes: Vec<(usize, acp_v2::StateUpdate)>,
    reported_usage: Option<ReportedTokenUsage>,
    token_usage: Option<TokenUsage>,
    usage_meta: Option<acp_v2::Meta>,
    cost: Option<SessionCost>,
    /// The agent's running total for this session and its subagents. It is unrelated to the
    /// tokens in the context window, and only the agent can add to it.
    cumulative_tokens: Option<u64>,
    prompt_capabilities: acp_v2::PromptCapabilities,
    available_commands: Vec<acp_v2::AvailableCommand>,
    _observe_prompt_capabilities: Task<anyhow::Result<()>>,
    _idle_sleep_subscriptions: Vec<Subscription>,
    terminals: HashMap<acp_v2::TerminalId, Entity<Terminal>>,
    pending_terminal_output: HashMap<acp_v2::TerminalId, Vec<Vec<u8>>>,
    pending_terminal_exit: HashMap<acp_v2::TerminalId, acp_v1::TerminalExitStatus>,
    had_error: bool,
    local_execution_error: Option<Arc<anyhow::Error>>,
    /// The user's unsent prompt text, persisted so it can be restored when reloading the thread.
    draft_prompt: Option<Vec<acp_v2::ContentBlock>>,
    /// Lets observers detect draft changes without comparing prompts.
    draft_prompt_revision: usize,
    /// The initial scroll position for the thread view, set during session registration.
    ui_scroll_position: Option<gpui::ListOffset>,
    /// A cursor over retained source, rather than a second text store, lets the UI
    /// reveal text gradually without changing the authoritative message.
    streaming_text_buffer: Option<StreamingTextBuffer>,
    idle_sleep_prevention: IdleSleepPrevention,
    /// One GPUI asset claim per image ID that has entered `entries`. Replaced images keep
    /// their claim until truncation or release.
    image_claims: HashMap<u64, Arc<gpui::Image>>,
    /// Number of leading entries whose images `NewEntry` has claimed.
    claimed_entry_count: usize,
}

impl AcpThread {
    pub fn new(
        parent_session_id: Option<acp_v2::SessionId>,
        title: Option<SharedString>,
        work_dirs: Option<PathList>,
        connection: Rc<dyn AgentConnection>,
        project: Entity<Project>,
        action_log: Entity<ActionLog>,
        session_id: acp_v2::SessionId,
        mut prompt_capabilities_rx: watch::Receiver<acp_v2::PromptCapabilities>,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt_capabilities = prompt_capabilities_rx.borrow().clone();
        let task = cx.spawn::<_, anyhow::Result<()>>(async move |this, cx| {
            loop {
                let caps = prompt_capabilities_rx.recv().await?;
                this.update(cx, |this, cx| {
                    this.prompt_capabilities = caps;
                    cx.emit(AcpThreadEvent::PromptCapabilitiesUpdated);
                })?;
            }
        });
        let idle_sleep_settings_subscription = cx.observe_global::<SettingsStore>(|this, cx| {
            this.update_idle_sleep_prevention(cx);
        });
        let idle_sleep_event_subscription =
            cx.subscribe_self(|this, event: &AcpThreadEvent, cx| match event {
                AcpThreadEvent::StatusChanged
                | AcpThreadEvent::EntriesRemoved(_)
                | AcpThreadEvent::ToolAuthorizationRequested(_)
                | AcpThreadEvent::ToolAuthorizationReceived(_)
                | AcpThreadEvent::ElicitationRequested(_)
                | AcpThreadEvent::ElicitationResponded(_) => {
                    if !this.uses_reported_activity() {
                        this.sync_local_action_state(cx);
                    }
                    this.update_idle_sleep_prevention(cx);
                }
                AcpThreadEvent::NewEntry => {
                    // One update can push several entries before this handler runs.
                    for ix in this.claimed_entry_count..this.entries.len() {
                        this.claim_images(ix, cx);
                    }
                    this.claimed_entry_count = this.entries.len();
                }
                AcpThreadEvent::EntryUpdated(ix) => this.claim_images(*ix, cx),
                AcpThreadEvent::PromptUpdated
                | AcpThreadEvent::ActivityConfirmedIdle
                | AcpThreadEvent::SubmissionUpdated(_)
                | AcpThreadEvent::TitleUpdated
                | AcpThreadEvent::NoticesUpdated
                | AcpThreadEvent::TokenUsageUpdated(_)
                | AcpThreadEvent::Retry(_)
                | AcpThreadEvent::SubagentSpawned(_)
                | AcpThreadEvent::SubagentAssociationUpdated
                | AcpThreadEvent::Stopped { .. }
                | AcpThreadEvent::Error
                | AcpThreadEvent::ConnectionLost
                | AcpThreadEvent::LoadError(_)
                | AcpThreadEvent::PromptCapabilitiesUpdated
                | AcpThreadEvent::Refusal
                | AcpThreadEvent::AvailableCommandsUpdated(_)
                | AcpThreadEvent::ModeUpdated(_)
                | AcpThreadEvent::ConfigOptionsUpdated(_)
                | AcpThreadEvent::WorkingDirectoriesUpdated => {}
            });
        cx.on_release(|this, cx| {
            for (_, image) in this.image_claims.drain() {
                image.release_asset(cx);
            }
        })
        .detach();

        let receipt_submissions = connection.receipt_submissions(&session_id, cx);
        Self {
            parent_session_id,
            session_info: AgentSessionInfo {
                session_id,
                work_dirs,
                title,
                updated_at: None,
                created_at: None,
                meta: None,
            },
            action_log,
            shared_buffers: Default::default(),
            entries: Default::default(),
            cursors: Default::default(),
            last_rewind: None,
            notices: Vec::new(),
            next_notice_id: 0,
            elicitations: ElicitationStore::default(),
            permission_requests: IndexMap::default(),
            subagents: IndexMap::default(),
            subagent_association: None,
            plans: HashMap::default(),
            visible_plan: None,
            plan_change_count: 0,
            provisional_title: None,
            project,
            running_turn: None,
            turn_id: 0,
            submissions: SessionSubmissions::new(
                receipt_submissions.map_or(SubmissionTransport::Completion, |transport| {
                    SubmissionTransport::Receipt(transport)
                }),
            ),
            activity: SessionActivity::default(),
            received_session_state: false,
            subagent_outcomes: Vec::new(),
            reported_usage: None,
            connection,
            token_usage: None,
            usage_meta: None,
            cost: None,
            cumulative_tokens: None,
            prompt_capabilities,
            available_commands: Vec::new(),
            _observe_prompt_capabilities: task,
            _idle_sleep_subscriptions: vec![
                idle_sleep_settings_subscription,
                idle_sleep_event_subscription,
            ],
            terminals: HashMap::default(),
            pending_terminal_output: HashMap::default(),
            pending_terminal_exit: HashMap::default(),
            had_error: false,
            local_execution_error: None,
            draft_prompt: None,
            draft_prompt_revision: 0,
            ui_scroll_position: None,
            streaming_text_buffer: None,
            idle_sleep_prevention: IdleSleepPrevention::Inactive,
            image_claims: HashMap::default(),
            claimed_entry_count: 0,
        }
    }
}

#[cfg(test)]
mod tests;
