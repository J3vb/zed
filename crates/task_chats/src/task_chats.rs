//! Starts Zed chats without a person, and follows how they are doing.
//!
//! These are normal chats: they are in the list of chats, and a person can open
//! them and go on. Nothing here opens a window in front or takes the focus.

mod open;
pub mod permissions;

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    time::Duration,
};

use acp_thread::{
    AcpThread, AcpThreadEvent, AgentModelId, AgentModelList, AgentThreadEntry,
    AssistantMessageChunk, ThreadStatus,
};
use agent_client_protocol::v2::schema as acp;
use agent_servers::{CLAUDE_AGENT_ID, limit_sessions};
use agent_settings::{AgentProfileId, AgentSettings, May};
use agent_ui::{
    Agent, AgentPanel, AgentThreadSource, ConversationView, CreateThreadOptions, ThreadId,
    thread_metadata_store::ThreadMetadataStore,
};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use gpui::{
    AnyWindowHandle, App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Global,
    Subscription, Task,
};
use language_model::{LanguageModel, LanguageModelRegistry, SelectedModel};
use project::{AgentId, Project, trusted_worktrees::TrustedWorktrees};
use settings::Settings as _;
use ui::{ActiveTheme as _, Color, SharedString};
use util::{ResultExt as _, path_list::PathList};

pub use open::{opened, panel_for};

/// The models of a server that has just started are not there right away.
const MAX_WAIT_FOR_MODEL: Duration = Duration::from_secs(20);

pub struct NewTaskChat {
    /// The folders that the agent works in. This can be a separate worktree.
    pub folders: PathList,
    pub agent: AgentId,
    /// `provider/model` for the Zed Agent, and for other agents the id that they
    /// give their model. It is an error when it is not there: no other model is
    /// used in its place, because that one could cost money.
    pub model: Option<String>,
    /// What the agent may do: a profile of the Zed Agent, or a mode of another agent.
    pub profile: Option<String>,
    /// For work where nobody is there to answer. Then the agent can only read files
    /// and do this, it never asks, and `profile` does not count.
    pub may: Option<May>,
    pub title: SharedString,
    /// Often only a text: `vec!["Hello".into()]`.
    pub prompt: Vec<acp::ContentBlock>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ChatState {
    Working,
    NeedsPermission,
    AsksQuestion,
    Finished,
    /// Someone pressed Stop.
    Stopped,
    Failed(SharedString),
    /// It does nothing, and how the last answer ended is not known, because Zed
    /// was closed after that.
    Idle,
}

impl ChatState {
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            Self::Working | Self::NeedsPermission | Self::AsksQuestion
        )
    }
}

/// The groups that tasks are shown in, the same everywhere.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TaskGroup {
    NeedsYourInput,
    ReadyForReview,
    Working,
    Waiting,
    Done,
}

impl TaskGroup {
    pub const ALL: [Self; 5] = [
        Self::NeedsYourInput,
        Self::ReadyForReview,
        Self::Working,
        Self::Waiting,
        Self::Done,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::NeedsYourInput => "Needs your input",
            Self::ReadyForReview => "Ready for review",
            Self::Working => "Working",
            Self::Waiting => "Waiting",
            Self::Done => "Done",
        }
    }

    pub fn color(self, cx: &App) -> Color {
        match self {
            Self::NeedsYourInput => Color::Warning,
            Self::ReadyForReview => Color::Accent,
            Self::Working => Color::Custom(cx.theme().colors().terminal_ansi_cyan),
            Self::Waiting => Color::Muted,
            Self::Done => Color::Success,
        }
    }
}

/// The state is another one than before.
pub struct StateChanged;

/// A chat that is open in the background. It stays in memory as long as this
/// exists, so drop it when there is nothing left to follow.
pub struct TaskChat {
    agent: AgentId,
    view: Entity<ConversationView>,
    thread: Entity<AcpThread>,
    state: ChatState,
    /// Counts the prompts, so that the result of an older one is not used.
    prompts: usize,
    is_sending: bool,
    /// The work that was the latest when a prompt was accepted. The agent has not
    /// started on the prompt as long as this is still the latest.
    accepted_during: Option<u64>,
    error: Option<SharedString>,
    limits: Option<Limits>,
    _answering: Task<()>,
    _changes_in_thread: [Subscription; 2],
    _changes_in_view: Subscription,
}

#[derive(Clone)]
struct Limits {
    may: May,
    folder: PathBuf,
}

impl EventEmitter<StateChanged> for TaskChat {}

#[derive(Default)]
struct StartedByZed(HashSet<acp::SessionId>);

impl Global for StartedByZed {}

/// Whether Zed wrote the prompt of this chat, and not the person.
pub fn is_task_chat(session: &acp::SessionId, cx: &App) -> bool {
    cx.try_global::<StartedByZed>()
        .is_some_and(|started| started.0.contains(session))
}

/// Starts a new chat in the background and sends the prompt.
pub async fn start(new: NewTaskChat, cx: &mut AsyncApp) -> Result<Entity<TaskChat>> {
    let agent = Agent::from(new.agent.clone());
    let is_native = agent == Agent::NativeAgent;
    let folder = new.folders.ordered_paths().next().cloned();
    let mut limits = match new.may {
        Some(may) => Some(Limits {
            may,
            folder: folder.context("this chat has no folder")?,
        }),
        None => None,
    };
    if let Some(limits) = &limits {
        ensure_can_limit(&new.agent, limits, cx).await?;
    }
    let native_model = match &new.model {
        Some(model) if is_native => Some(find_model(model, cx).await?),
        _ => None,
    };
    if is_native
        && limits.is_none()
        && let Some(profile) = &new.profile
    {
        let profile_id = AgentProfileId(profile.as_str().into());
        let is_known = cx.update(|cx| {
            AgentSettings::get_global(cx)
                .profiles
                .contains_key(&profile_id)
        });
        ensure!(is_known, "there is no profile \"{profile}\"");
    }

    let (panel, window) = panel_for(new.folders, cx).await?;
    let mut starting = Starting {
        limits: None,
        chat: None,
        cx: cx.clone(),
    };
    // Another chat that opens in this folder in the meantime gets the limits too.
    if let Some(limits) = &limits {
        let before = cx.update(|cx| limit_agent(&new.agent, &limits.folder, Some(limits.may), cx));
        starting.limits = Some((limits.folder.clone(), before));
    }
    let (thread_id, view) = window.update(cx, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            let thread_id = panel.create_thread_with_options(
                CreateThreadOptions {
                    agent: Some(agent),
                    ..Default::default()
                },
                AgentThreadSource::AgentPanel,
                window,
                cx,
            );
            let view = panel.conversation_view_for_id(&thread_id, cx).cloned();
            (thread_id, view)
        })
    })?;
    starting.chat = Some((panel.clone(), window, thread_id));
    let view = view.context("the chat did not open")?;

    let started = async {
        let thread = opened(&view, cx).await;
        if let Some((folder, before)) = starting.limits.take() {
            cx.update(|cx| limit_sessions(&folder, before, cx));
        }
        let thread = thread?;
        if let Some(limits) = &mut limits {
            limits.folder = cx.update(|cx| {
                folder_as_opened(&limits.folder, thread.read(cx).project().read(cx), cx)
            });
        }
        cx.update(|cx| {
            let worktrees = thread.read(cx).project().read(cx).worktree_store();
            ensure!(
                !TrustedWorktrees::has_restricted_worktrees(&worktrees, cx),
                "this project is not trusted yet. Open it and choose to trust it first"
            );
            Ok(())
        })?;
        if is_native {
            cx.update(|cx| {
                let native = view
                    .read(cx)
                    .as_native_thread(cx)
                    .context("the chat did not open")?;
                native.update(cx, |native, cx| {
                    // A profile can bring its own model, so the model comes last.
                    if let Some(limits) = &limits {
                        native.set_may(limits.may, Some(limits.folder.clone()), cx);
                    } else if let Some(profile) = &new.profile {
                        native.set_profile(AgentProfileId(profile.as_str().into()), cx);
                    }
                    if let Some(model) = native_model {
                        native.set_model(model, cx);
                    }
                });
                anyhow::Ok(())
            })?;
        } else {
            if limits.is_some() {
                choose_mode(&thread, ASK_FIRST, cx).await?;
            } else if let Some(profile) = &new.profile {
                choose_mode(&thread, profile, cx).await?;
            }
            if let Some(model) = &new.model {
                choose_model(&thread, model, cx).await?;
            }
        }
        anyhow::Ok(thread)
    }
    .await;
    let thread = match started {
        Ok(thread) => thread,
        Err(error) => {
            starting.chat = None;
            remove_empty_chat(&panel, window, thread_id, cx)?;
            return Err(error);
        }
    };
    let naming = thread.update(cx, |thread, cx| thread.set_title(new.title.clone(), cx));
    if let Err(error) = naming.await {
        log::warn!("the agent did not take over the name of the chat: {error:#}");
    }
    cx.update(|cx| {
        ThreadMetadataStore::global(cx).update(cx, |store, cx| {
            // Some agents make up a name of their own later.
            store.set_title_override(thread_id, new.title, cx);
        })
    });
    let chat = cx.new(|cx| TaskChat::new(new.agent, view, thread, cx));
    chat.update(cx, |chat, cx| {
        chat.limits = limits;
        chat.send(new.prompt, cx);
    });
    starting.chat = None;
    Ok(chat)
}

/// Cleans up when nobody waits for the chat anymore, such as when the person
/// presses Stop before the agent has started.
struct Starting {
    /// The folder, and its limits from before.
    limits: Option<(PathBuf, Option<acp::Meta>)>,
    chat: Option<(Entity<AgentPanel>, AnyWindowHandle, ThreadId)>,
    cx: AsyncApp,
}

impl Drop for Starting {
    fn drop(&mut self) {
        let (limits, chat) = (self.limits.take(), self.chat.take());
        if limits.is_none() && chat.is_none() {
            return;
        }
        // Zed can be in the middle of an update here.
        self.cx
            .spawn(async move |cx| {
                if let Some((folder, before)) = limits {
                    cx.update(|cx| limit_sessions(&folder, before, cx));
                }
                if let Some((panel, window, thread_id)) = chat {
                    remove_empty_chat(&panel, window, thread_id, cx).log_err();
                }
            })
            .detach();
    }
}

/// An empty chat that nobody asked for should not stay in the list.
fn remove_empty_chat(
    panel: &Entity<AgentPanel>,
    window: AnyWindowHandle,
    thread_id: ThreadId,
    cx: &mut AsyncApp,
) -> Result<()> {
    window.update(cx, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.remove_thread_without_activating_draft(thread_id, window, cx);
        })
    })
}

/// Zed follows links when it opens a folder, so the project can have another path.
fn folder_as_opened(folder: &Path, project: &Project, cx: &App) -> PathBuf {
    let Ok(real_folder) = folder.canonicalize() else {
        return folder.to_path_buf();
    };
    project
        .visible_worktrees(cx)
        .map(|worktree| worktree.read(cx).abs_path())
        .find(|path| path.canonicalize().is_ok_and(|path| path == real_folder))
        .map_or_else(|| folder.to_path_buf(), |path| path.to_path_buf())
}

/// The mode in which Claude asks before it does something. Zed answers that.
const ASK_FIRST: &str = "default";

async fn ensure_can_limit(agent: &AgentId, limits: &Limits, cx: &mut AsyncApp) -> Result<()> {
    if agent.0.as_ref() == CLAUDE_AGENT_ID {
        return Ok(());
    }
    ensure!(
        Agent::from(agent.clone()) == Agent::NativeAgent,
        "Zed cannot limit what {} may do, so it cannot do this without you",
        agent.0
    );
    if limits.may.run_commands {
        let checking = check_sandbox(limits.folder.clone());
        cx.background_spawn(checking).await?;
    }
    Ok(())
}

/// Commands of the Zed Agent need the sandbox when nobody is there to look at them.
pub async fn check_sandbox(folder: PathBuf) -> Result<()> {
    let sandbox = acp_thread::SandboxWrap {
        writable_paths: vec![folder],
        extra_write_paths: Vec::new(),
        protected_paths: Vec::new(),
        network: acp_thread::SandboxNetworkAccess::None,
        allow_fs_write: false,
    };
    sandbox.can_create_sandbox().map_err(|error| {
        anyhow!(
            "commands need the sandbox of Zed, and that does not work on this PC: {}",
            error.user_facing_message()
        )
    })
}

/// Chats of this agent in this folder get these limits, also when they open again.
/// The Zed Agent remembers its limits itself. Returns what the limits were before.
pub fn limit_agent(
    agent: &AgentId,
    folder: &Path,
    may: Option<May>,
    cx: &mut App,
) -> Option<acp::Meta> {
    let options = may
        .filter(|_| agent.0.as_ref() == CLAUDE_AGENT_ID)
        .map(permissions::claude_options);
    limit_sessions(folder, options, cx)
}

/// Gives a chat that exists already the limits again, whatever was chosen in it.
pub async fn limit(
    chat: &Entity<TaskChat>,
    may: May,
    folder: PathBuf,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (agent, view, thread) = chat.read_with(cx, |chat, _| {
        (chat.agent.clone(), chat.view.clone(), chat.thread.clone())
    });
    let folder = thread.read_with(cx, |thread, cx| {
        folder_as_opened(&folder, thread.project().read(cx), cx)
    });
    let limits = Limits {
        may,
        folder: folder.clone(),
    };
    ensure_can_limit(&agent, &limits, cx).await?;
    let native = view.read_with(cx, |view, cx| view.as_native_thread(cx));
    match native {
        Some(native) => native.update(cx, |native, cx| native.set_may(may, Some(folder), cx)),
        None => choose_mode(&thread, ASK_FIRST, cx).await?,
    }
    chat.update(cx, |chat, cx| {
        chat.limits = Some(limits);
        chat.look(cx);
    });
    Ok(())
}

/// The chat shows this as a small label after the prompt.
pub fn context_block(text: String) -> acp::ContentBlock {
    let uri = acp_thread::MentionUri::GitDiff {
        base_ref: "the last run".into(),
    };
    acp::ContentBlock::Resource(acp::EmbeddedResource::new(
        acp::EmbeddedResourceResource::TextResourceContents(acp::TextResourceContents::new(
            text,
            uri.to_uri().to_string(),
        )),
    ))
}

/// Follows a chat that exists already, and loads it in the background when it is
/// not open.
pub async fn attach(
    agent: AgentId,
    session: acp::SessionId,
    cx: &mut AsyncApp,
) -> Result<Entity<TaskChat>> {
    let metadata = cx
        .update(|cx| {
            ThreadMetadataStore::try_global(cx)?
                .read(cx)
                .entry_by_session(&session)
                .filter(|metadata| metadata.agent_id == agent)
                .cloned()
        })
        .context("this PC does not have this chat")?;
    let (panel, window) = panel_for(metadata.folder_paths().clone(), cx).await?;
    let view = window.update(cx, |_, window, cx| {
        panel.update(cx, |panel, cx| {
            panel.load_thread_in_background(
                Agent::from(agent.clone()),
                metadata.thread_id,
                window,
                cx,
            )
        })
    })?;
    let thread = opened(&view, cx).await?;
    Ok(cx.new(|cx| TaskChat::new(agent, view, thread, cx)))
}

impl TaskChat {
    fn new(
        agent: AgentId,
        view: Entity<ConversationView>,
        thread: Entity<AcpThread>,
        cx: &mut Context<Self>,
    ) -> Self {
        let session = thread.read(cx).session_id().clone();
        cx.default_global::<StartedByZed>().0.insert(session);
        let mut this = Self {
            agent,
            state: ChatState::Idle,
            prompts: 0,
            is_sending: false,
            accepted_during: None,
            error: None,
            limits: None,
            _answering: Task::ready(()),
            _changes_in_thread: Self::follow(&thread, cx),
            _changes_in_view: cx.observe(&view, |this, view, cx| {
                // A chat that moves to another PC goes on in the same view.
                if let Some(thread) = view.read(cx).root_thread(cx)
                    && thread != this.thread
                {
                    this._changes_in_thread = Self::follow(&thread, cx);
                    this.thread = thread;
                }
                this.look(cx);
            }),
            view,
            thread,
        };
        this.state = this.read_state(cx);
        this
    }

    fn follow(thread: &Entity<AcpThread>, cx: &mut Context<Self>) -> [Subscription; 2] {
        [
            cx.observe(thread, |this, _, cx| this.look(cx)),
            cx.subscribe(thread, |this, _, event: &AcpThreadEvent, cx| {
                if let AcpThreadEvent::LoadError(error) = event {
                    this.error = Some(error.to_string().into());
                }
                this.look(cx);
            }),
        ]
    }

    pub fn agent(&self) -> &AgentId {
        &self.agent
    }

    pub fn session_id(&self, cx: &App) -> acp::SessionId {
        self.thread.read(cx).session_id().clone()
    }

    pub fn thread(&self) -> &Entity<AcpThread> {
        &self.thread
    }

    pub fn view(&self) -> &Entity<ConversationView> {
        &self.view
    }

    pub fn state(&self) -> &ChatState {
        &self.state
    }

    /// Sends another message. This also works when the chat finished, failed or was
    /// stopped. A chat that is working stops with that first.
    pub fn send(&mut self, prompt: Vec<acp::ContentBlock>, cx: &mut Context<Self>) {
        self.prompts += 1;
        self.is_sending = true;
        self.accepted_during = None;
        self.error = None;
        let prompt_number = self.prompts;
        let before = self.thread.read(cx).activity_generation();
        let submission = self.thread.update(cx, |thread, cx| thread.send(prompt, cx));
        let session = self.session_id(cx);
        if let Some(store) = ThreadMetadataStore::try_global(cx) {
            store.update(cx, |store, cx| {
                let thread_id = store
                    .entry_by_session(&session)
                    .map(|entry| entry.thread_id);
                if let Some(thread_id) = thread_id {
                    store.update_interacted_at(&thread_id, chrono::Utc::now(), cx);
                }
            });
        }
        self.look(cx);
        cx.spawn(async move |this, cx| {
            let result = submission.await;
            this.update(cx, |this, cx| {
                if this.prompts != prompt_number {
                    return;
                }
                this.is_sending = false;
                match result {
                    Ok(Some(acp_thread::SubmissionResponse::Accepted(_))) => {
                        this.accepted_during = Some(before);
                    }
                    Ok(_) => {}
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                this.look(cx);
            })
            // The chat is not followed anymore.
            .ok();
        })
        .detach();
    }

    pub fn stop(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.thread.update(cx, |thread, cx| {
            let stopping = thread.cancel(cx);
            thread.stop_background_terminals(cx);
            stopping
        })
    }

    /// What the agent wrote last, without its thoughts.
    pub fn last_answer(&self, cx: &App) -> Option<String> {
        self.thread
            .read(cx)
            .entries()
            .iter()
            .rev()
            .take_while(|entry| !matches!(entry, AgentThreadEntry::UserMessage(_)))
            .find_map(|entry| {
                let AgentThreadEntry::AssistantMessage(message) = entry else {
                    return None;
                };
                let text: String = message
                    .chunks
                    .iter()
                    .filter_map(|chunk| match chunk {
                        AssistantMessageChunk::Message { block, .. } => Some(block.to_markdown(cx)),
                        AssistantMessageChunk::Thought { .. } => None,
                    })
                    .collect();
                let text = text.trim();
                (!text.is_empty()).then(|| text.to_string())
            })
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let state = self.read_state(cx);
        if state == ChatState::NeedsPermission
            && let Some(limits) = self.limits.clone()
        {
            let thread = self.thread.clone();
            // The chat can not change while it tells that it changed.
            self._answering = cx.spawn(async move |this, cx| {
                cx.update(|cx| {
                    permissions::answer_unattended(&thread, limits.may, &limits.folder, cx)
                });
                this.update(cx, |this, cx| {
                    let state = this.read_state(cx);
                    this.change_state(state, cx);
                })
                .ok();
            });
            return;
        }
        self.change_state(state, cx);
    }

    fn change_state(&mut self, state: ChatState, cx: &mut Context<Self>) {
        if state != self.state {
            self.state = state;
            cx.emit(StateChanged);
            cx.notify();
        }
    }

    fn read_state(&self, cx: &App) -> ChatState {
        let thread = self.thread.read(cx);
        if thread.pending_permission_requests().next().is_some() {
            return ChatState::NeedsPermission;
        }
        if thread.is_waiting_for_confirmation()
            || self.view.read(cx).root_thread_is_waiting_for_input(cx)
        {
            return ChatState::AsksQuestion;
        }
        let generation = thread.activity_generation();
        if thread.status() == ThreadStatus::Generating
            || self.is_sending
            || self.accepted_during == Some(generation)
        {
            return ChatState::Working;
        }
        let stop_reason = match thread.foreground_state() {
            Some(acp::StateUpdate::Idle(idle)) => idle.stop_reason.as_ref(),
            _ => None,
        };
        if matches!(stop_reason, Some(acp::StopReason::Cancelled)) {
            return ChatState::Stopped;
        }
        if thread.had_error() || self.error.is_some() {
            let reason = match stop_reason {
                Some(acp::StopReason::Refusal) => Some("The model refused to answer this.".into()),
                Some(acp::StopReason::MaxTokens) => {
                    Some("The answer became too long for the model.".into())
                }
                _ => None,
            };
            return ChatState::Failed(
                self.error
                    .clone()
                    .or(reason)
                    .unwrap_or_else(|| "The agent stopped with an error.".into()),
            );
        }
        match stop_reason {
            Some(_) => ChatState::Finished,
            // Zed itself notes no reason when it stops an agent.
            None if generation > 0 => ChatState::Stopped,
            None => ChatState::Idle,
        }
    }
}

/// Finds the model that has exactly this `provider/model`, and waits for it for a
/// moment.
async fn find_model(id: &str, cx: &mut AsyncApp) -> Result<LanguageModel> {
    let selected: SelectedModel = id.parse().map_err(|error: String| anyhow!(error))?;
    let give_up = cx.background_executor().now() + MAX_WAIT_FOR_MODEL;
    loop {
        let model = cx.update(|cx| {
            LanguageModelRegistry::global(cx).update(cx, |registry, cx| {
                registry
                    .provider(&selected.provider)
                    .filter(|provider| provider.is_authenticated(cx))?;
                registry.select_model(&selected, cx)
            })
        });
        if let Some(model) = model {
            ensure!(
                model.disabled_reason.is_none(),
                "the model {} cannot be used right now",
                model.name.0
            );
            return Ok(model);
        }
        if cx.background_executor().now() >= give_up {
            bail!("the model {} is not available", selected.model.0);
        }
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
    }
}

async fn choose_model(thread: &Entity<AcpThread>, model: &str, cx: &mut AsyncApp) -> Result<()> {
    let selector = thread.read_with(cx, |thread, _| {
        thread.connection().model_selector(thread.session_id())
    });
    let Some(selector) = selector else {
        return choose_option(
            thread,
            acp::SessionConfigOptionCategory::Model,
            model,
            "model",
            cx,
        )
        .await;
    };
    let id = AgentModelId::new(model.to_string());
    let models = cx.update(|cx| selector.list_models(cx)).await?;
    let found = match &models {
        AgentModelList::Flat(models) => models.iter().find(|model| model.id == id),
        AgentModelList::Grouped(groups) => groups.values().flatten().find(|model| model.id == id),
    };
    ensure!(
        found.is_some_and(|model| model.disabled.is_none()),
        "the model {model} is not available"
    );
    cx.update(|cx| {
        selector.mark_thread_only(cx);
        selector.select_model(id, cx)
    })
    .await
}

async fn choose_mode(thread: &Entity<AcpThread>, mode: &str, cx: &mut AsyncApp) -> Result<()> {
    let modes = cx.update(|cx| {
        let thread = thread.read(cx);
        thread.connection().session_modes(thread.session_id(), cx)
    });
    let Some(modes) = modes else {
        return choose_option(
            thread,
            acp::SessionConfigOptionCategory::Mode,
            mode,
            "mode",
            cx,
        )
        .await;
    };
    let id = modes
        .all_modes()
        .into_iter()
        .map(|mode| mode.value)
        .find(|id| id.0.as_ref() == mode)
        .with_context(|| format!("the mode {mode} is not available"))?;
    cx.update(|cx| modes.set_mode(id, cx)).await
}

async fn choose_option(
    thread: &Entity<AcpThread>,
    category: acp::SessionConfigOptionCategory,
    choice: &str,
    kind: &str,
    cx: &mut AsyncApp,
) -> Result<()> {
    let setting = cx.update(|cx| {
        let session = thread.read(cx).session_id().clone();
        let options = thread
            .read(cx)
            .connection()
            .session_config_options(&session, cx)
            .with_context(|| format!("this agent has no {kind} to choose"))?;
        let option = options
            .config_options()
            .into_iter()
            .find(|option| {
                option.category.as_ref() == Some(&category)
                    && choices(option)
                        .iter()
                        .any(|value| value.0.as_ref() == choice)
            })
            .with_context(|| format!("the {kind} {choice} is not available"))?;
        anyhow::Ok(options.set_config_option(
            option.config_id,
            acp::SessionConfigOptionValue::id(choice.to_string()),
            cx,
        ))
    })?;
    setting.await?;
    Ok(())
}

fn choices(option: &acp::SessionConfigOption) -> Vec<acp::SessionConfigValueId> {
    let acp::SessionConfigKind::Select(select) = &option.kind else {
        return Vec::new();
    };
    match &select.options {
        acp::SessionConfigSelectOptions::Ungrouped(options) => {
            options.iter().map(|option| option.value.clone()).collect()
        }
        acp::SessionConfigSelectOptions::Grouped(groups) => groups
            .iter()
            .flat_map(|group| &group.options)
            .map(|option| option.value.clone())
            .collect(),
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests;
