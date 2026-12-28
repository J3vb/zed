mod command_dispatch;
mod commands;
mod connection;
mod environment;
mod execution;
mod execution_events;
mod model_selection;
mod native_submission;
mod project_context;
mod project_events;
mod sessions;
mod skill_discovery;
mod skill_resolution;
mod subagent;
mod thread_persistence;
mod worktree_rules;
#[cfg(test)]
use agent_skills::{
    MAX_SKILL_DESCRIPTIONS_SIZE, MAX_SKILL_FILE_SIZE, SkillScopeId, SkillSource, global_skills_dir,
};
#[cfg(test)]
use collections::{HashSet, IndexMap};
pub use commands::*;
pub use environment::*;
pub(crate) use execution::*;
#[cfg(test)]
use futures::{StreamExt as _, channel::mpsc};
#[cfg(test)]
use gpui::{SharedString, TaskExt};
#[cfg(test)]
use language_model::{LanguageModel, LanguageModelProvider};
pub use model_selection::*;
#[cfg(test)]
use project::{WorktreeId, trusted_worktrees::TrustedWorktrees};
pub use project_context::*;
#[cfg(test)]
use prompt_store::{RulesFileContext, WorktreeContext};
pub use sessions::*;
#[cfg(test)]
use settings::{LanguageModelSelection, Settings as _};
pub use skill_discovery::*;
pub use skill_resolution::*;
pub use subagent::*;
#[cfg(test)]
use util::path_list::PathList;
#[cfg(test)]
use util::rel_path::RelPath;

use worktree_rules::{
    AGENTS_PREFIX, RULES_FILE_REL_PATHS, expand_project_skills_directories,
    project_skill_files_from_worktree,
};

mod db;
mod global_skills;
mod legacy_thread;
mod native_agent_server;
pub mod outline;
mod pattern_extraction;
pub mod personal_host;
mod sandboxing;
mod templates;

#[cfg(test)]
mod tests;
mod thread;
mod thread_store;
mod tool_permissions;
mod tools;

use context_server::ContextServerId;
pub use db::*;
pub use global_skills::*;
pub use native_agent_server::NativeAgentServer;
pub use pattern_extraction::*;
pub use sandboxing::{
    SANDBOX_WRITE_EXCEPTIONS, ThreadSandbox, sandbox_worktree_writable_paths,
    settings_sandbox_policy, settings_thread_sandbox,
};
pub use shell_command_parser::extract_commands;
pub use templates::*;
pub use thread::*;
pub use thread_store::*;
pub use tool_permissions::*;
pub use tools::*;

use acp_thread::{AcpThread, AgentModelId, ClientUserMessageId, ProcessOutput};
use agent_client_protocol::v2::schema as acp_v2;
use agent_skills::{Skill, SkillIndex};
use anyhow::{Context as _, Result, anyhow};
use collections::HashMap;

use fs::Fs;
use futures::channel::oneshot;
use futures::future::Shared;
use gpui::{App, AppContext, AsyncApp, Entity, EntityId, Subscription, Task, WeakEntity};
use language_model::LanguageModelRegistry;
use project::{AgentId, Project};
use rand::Rng as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::{Arc, LazyLock};
use std::time::Duration;

/// Implemented by the UI layer to provide the ability for agent tools to create
/// sibling threads that appear in the agent panel.
///
/// `agent_ui::AgentPanel` installs an implementation of this trait on the
/// `NativeAgent` when it sets up a connection. Tools in a native-agent thread
/// then discover and use the host via `NativeThreadEnvironment`. The UI side
/// is responsible for keeping the installed host current; a host whose
/// backing UI has been torn down will fail its first request with a clear
/// error rather than being detected up front.
pub trait SiblingThreadHost {
    fn create_sibling_thread(
        &self,
        request: SiblingThreadRequest,
        cx: &mut AsyncApp,
    ) -> Task<Result<SiblingThreadInfo>>;

    fn list_available_agents(&self, cx: &mut App) -> Result<AvailableAgents>;
}

pub struct NativeAgent {
    /// Session ID -> Session mapping
    sessions: HashMap<acp_v2::SessionId, Session>,
    pending_sessions: HashMap<acp_v2::SessionId, PendingSession>,
    thread_store: Entity<ThreadStore>,
    /// Project-specific state keyed by project EntityId
    projects: HashMap<EntityId, ProjectState>,
    /// Shared templates for all threads
    templates: Arc<Templates>,
    /// Cached model information
    models: LanguageModels,
    /// Handler installed by the UI for `create_thread` / `list_agents_and_models` tools.
    sibling_thread_host: Option<Rc<dyn SiblingThreadHost>>,
    fs: Arc<dyn Fs>,
    _subscriptions: Vec<Subscription>,
    /// Tracks the lifecycle of global skills directory observation. We
    /// don't eagerly watch (or even check for) `~/.agents/skills/` at
    /// startup; users who never engage with the agent panel pay zero
    /// filesystem cost. The watch is kicked off lazily by
    /// [`Self::ensure_skills_scan_started`], which is called from the
    /// three agent-panel interaction points: input box focus, slash
    /// autocomplete, and conversation submit.
    skills_state: SkillsState,
}

#[derive(Default)]
enum SkillsState {
    /// No scan or watch is active. A user-interaction trigger will kick
    /// off a fresh scan.
    #[default]
    Idle,
    /// A one-shot scan task is in flight. It checks whether
    /// `~/.agents/skills/` exists; if so, transitions to `Watching`,
    /// otherwise back to `Idle`.
    Scanning,
    /// A watch task is observing `~/.agents/skills/`. It transitions
    /// back to `Idle` if the watched directory itself is removed.
    Watching,
}

impl gpui::EventEmitter<SkillLoadingIssuesUpdated> for NativeAgent {}

impl NativeAgent {
    pub fn new(
        thread_store: Entity<ThreadStore>,
        templates: Arc<Templates>,
        fs: Arc<dyn Fs>,
        cx: &mut App,
    ) -> Entity<NativeAgent> {
        log::debug!("Creating new NativeAgent");

        cx.new(|cx| {
            let subscriptions = vec![
                cx.subscribe(
                    &LanguageModelRegistry::global(cx),
                    Self::handle_models_updated_event,
                ),
                // Flush thread content on quit so an in-flight async save
                // can't leave a thread orphaned ("no thread found with ID").
                cx.on_app_quit(Self::flush_threads_on_quit),
                // A project can be here without a session, so closing sessions
                // doesn't remove every project's skills from the index.
                cx.on_release(|this, cx| {
                    let index = cx.default_global::<SkillIndex>();
                    for project_id in this.projects.keys() {
                        index.remote_global_skills.remove(project_id);
                    }
                }),
            ];

            if !cx.has_global::<SkillIndex>() {
                cx.set_global(SkillIndex::default());
            }

            Self {
                sessions: HashMap::default(),
                pending_sessions: HashMap::default(),
                thread_store,
                projects: HashMap::default(),
                templates,
                models: LanguageModels::new(cx),
                sibling_thread_host: None,
                fs,
                _subscriptions: subscriptions,
                skills_state: SkillsState::default(),
            }
        })
    }

    pub fn set_sibling_thread_host(&mut self, host: Rc<dyn SiblingThreadHost>) {
        self.sibling_thread_host = Some(host);
    }

    pub fn sibling_thread_host(&self) -> Option<Rc<dyn SiblingThreadHost>> {
        self.sibling_thread_host.clone()
    }
}

/// Wrapper struct that implements the AgentConnection trait
#[derive(Clone)]
pub struct NativeAgentConnection(pub Entity<NativeAgent>);

impl NativeAgentConnection {
    pub fn thread(&self, session_id: &acp_v2::SessionId, cx: &App) -> Option<Entity<Thread>> {
        self.0
            .read(cx)
            .sessions
            .get(session_id)
            .map(|session| session.thread.clone())
    }

    /// Forwards to [`NativeAgent::ensure_skills_scan_started`]. The
    /// agent panel calls this from its three user-interaction trigger
    /// points (input box focus, slash-autocomplete invocation, and
    /// conversation submit) so that the skills directory is observed
    /// only when the user is actually engaging with the panel.
    pub fn ensure_skills_scan_started(&self, cx: &mut App) {
        self.0
            .update(cx, |agent, cx| agent.ensure_skills_scan_started(cx));
    }

    pub fn refresh_skills_for_project(&self, project: Entity<Project>, cx: &mut App) {
        self.0.update(cx, |agent, cx| {
            let project_id = agent.get_or_create_project_state(&project, cx);
            agent.ensure_skills_scan_started(cx);
            if let Some(state) = agent.projects.get_mut(&project_id) {
                state.project_context_needs_refresh.send(()).ok();
            }
        });
    }

    pub fn available_skills(
        &self,
        session_id: &acp_v2::SessionId,
        cx: &App,
    ) -> Vec<NativeAvailableSkill> {
        self.0
            .read(cx)
            .session_project_state(session_id)
            .map(|state| {
                state
                    .skills
                    .iter()
                    .map(NativeAvailableSkill::from)
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn load_thread(
        &self,
        id: acp_v2::SessionId,
        project: Entity<Project>,
        cx: &mut App,
    ) -> Task<Result<Entity<Thread>>> {
        self.0
            .update(cx, |this, cx| this.load_thread(id, project, cx))
    }
}

pub static ZED_AGENT_ID: LazyLock<AgentId> = LazyLock::new(|| AgentId::new("Zed Agent"));

pub fn available_native_agent(cx: &App) -> AvailableAgent {
    let registry = LanguageModelRegistry::read_global(cx);
    let default = registry.default_model();
    let mut models = Vec::new();
    for provider in registry.providers() {
        if !provider.is_authenticated(cx) {
            continue;
        }
        let provider_id = provider.id();
        for model in provider.provided_models(cx) {
            let id = format!("{}/{}", provider_id.0, model.id().0);
            let is_default = default.as_ref().is_some_and(|default| {
                default.provider_id == provider_id && default.id == model.id
            });
            models.push(AvailableModel {
                id,
                name: model.name().0,
                is_default,
            });
        }
    }

    AvailableAgent {
        id: ZED_AGENT_ID.to_string(),
        name: ZED_AGENT_ID.0.clone(),
        is_native: true,
        models,
    }
}

#[cfg(test)]
mod internal_tests;
