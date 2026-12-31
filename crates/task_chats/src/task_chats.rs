//! Starts Zed chats without a person, and follows how they are doing.
//!
//! These are normal chats: they are in the list of chats, and a person can open
//! them and go on. Nothing here opens a window in front or takes the focus.

mod open;

use std::{collections::HashSet, time::Duration};

use acp_thread::{
    AcpThread, AcpThreadEvent, AgentModelId, AgentModelList, AgentThreadEntry,
    AssistantMessageChunk, ThreadStatus,
};
use agent_client_protocol::v2::schema as acp;
use agent_settings::{AgentProfileId, AgentSettings};
use agent_ui::{
    Agent, AgentThreadSource, ConversationView, CreateThreadOptions,
    thread_metadata_store::ThreadMetadataStore,
};
use anyhow::{Context as _, Result, anyhow, bail, ensure};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Global, Subscription, Task,
};
use language_model::{LanguageModel, LanguageModelRegistry, SelectedModel};
use project::{AgentId, trusted_worktrees::TrustedWorktrees};
use settings::Settings as _;
use ui::{ActiveTheme as _, Color, SharedString};
use util::path_list::PathList;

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
    _changes_in_thread: [Subscription; 2],
    _changes_in_view: Subscription,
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
    let native_model = match &new.model {
        Some(model) if is_native => Some(find_model(model, cx).await?),
        _ => None,
    };
    if is_native && let Some(profile) = &new.profile {
        let profile_id = AgentProfileId(profile.as_str().into());
        let is_known = cx.update(|cx| {
            AgentSettings::get_global(cx)
                .profiles
                .contains_key(&profile_id)
        });
        ensure!(is_known, "there is no profile \"{profile}\"");
    }

    let (panel, window) = panel_for(new.folders, cx).await?;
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
    let view = view.context("the chat did not open")?;

    let started = async {
        let thread = opened(&view, cx).await?;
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
                    if let Some(profile) = &new.profile {
                        native.set_profile(AgentProfileId(profile.as_str().into()), cx);
                    }
                    if let Some(model) = native_model {
                        native.set_model(model, cx);
                    }
                });
                anyhow::Ok(())
            })?;
        } else {
            if let Some(profile) = &new.profile {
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
            // An empty chat that nobody asked for should not stay in the list.
            window.update(cx, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    panel.remove_thread_without_activating_draft(thread_id, window, cx);
                })
            })?;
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
    chat.update(cx, |chat, cx| chat.send(new.prompt, cx));
    Ok(chat)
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
        self.thread.update(cx, |thread, cx| thread.cancel(cx))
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
