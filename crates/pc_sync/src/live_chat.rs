//! Runs a chat on one PC and shows it on the other.
//!
//! The PC that a chat runs on keeps it open in its own agent panel and sends
//! what changes. The other PC shows that as a normal chat, and sends back what
//! the person writes, chooses and answers.

use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

use acp_thread::{
    AcpThread, AcpThreadEvent, AgentConnection, AgentDescriptionFormat, AgentModelIcon,
    AgentModelId, AgentModelInfo, AgentModelList, AgentModelSelector, AgentSessionConfigOptions,
    AgentSessionModes, AgentThreadEntry, ReceiptSessionSubmissions, ReceiptSubmission, TokenUsage,
    mirror::{
        MirrorAnswer, MirrorItem, MirrorPlan, MirrorQuestion, MirroredQuestion,
        mirrored_user_message_id,
    },
};
use action_log::ActionLog;
use agent_ui::{Agent, CreateThreadOptions};
use anyhow::anyhow;
use language_model::DisabledReason;
use project::AgentId;
use settings::SettingsStore;
use task_chats::{opened, panel_for};
use ui::IconName;

use super::*;
use crate::{
    git_files,
    projects::ProjectFolder,
    this_pc::{chat_id, local_paths, metadata_of, read_chat},
    zed_agent_options,
};

const TIME_BETWEEN_NEWS: Duration = Duration::from_millis(120);
const TERMINAL_CHECK: Duration = Duration::from_millis(500);
const MAX_OPENING_TIME: Duration = Duration::from_secs(90);
/// The person waits for this before Zed closes.
const MAX_HANDING_OVER_TIME: Duration = Duration::from_secs(20);
/// Short breaks in the home network should not be seen in a chat.
const BEFORE_GOING_ON_HERE: Duration = Duration::from_secs(8);

#[derive(Serialize, Deserialize)]
pub(super) enum Ask {
    /// Answered with [`News`] that has everything.
    Show {
        chat: String,
    },
    Hide {
        chat: String,
    },
    /// Answered with the id of the message.
    Send {
        chat: String,
        content: serde_json::Value,
    },
    Stop {
        chat: String,
    },
    Answer {
        chat: String,
        question: String,
        answer: MirrorAnswer,
    },
    SelectModel {
        chat: String,
        model: String,
        /// It does not become the model for new chats.
        is_for_this_chat: bool,
    },
    SetFavoriteModel {
        chat: String,
        model: String,
        is_favorite: bool,
    },
    SetMode {
        chat: String,
        mode: acp::SessionConfigValueId,
    },
    SetOption {
        chat: String,
        id: acp::SessionConfigId,
        value: acp::SessionConfigOptionValue,
    },
    /// Answered with the session of a new, empty chat.
    New {
        agent_id: String,
        project: Vec<ProjectFolder>,
    },
    /// The chats that are working right now. For the list of chats.
    Working(Vec<String>),
    /// The chat runs there from now on. Answered with whether that is possible yet.
    Place {
        chat: String,
        place: PcKind,
    },
    /// Answered with the repositories of the project.
    LookAtGit {
        project: Vec<ProjectFolder>,
    },
    Push {
        project: Vec<ProjectFolder>,
    },
    Pull {
        project: Vec<ProjectFolder>,
        repositories: Vec<Repository>,
    },
    /// Answered with whether it could be used. If not, everything has to be sent.
    News(Box<News>),
}

/// What to do with files that are not in Git when a chat moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Files {
    Ask,
    Push,
    Leave,
}

#[derive(Debug)]
pub enum Moved {
    Done,
    /// The person has to choose first. The chat is still where it was.
    NotInGit(Vec<Repository>),
}

/// What changed in a chat since the last news.
#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct News {
    chat: String,
    number: u64,
    is_everything: bool,
    entries: Vec<(usize, Vec<MirrorItem>)>,
    rest: Rest,
}

/// Small enough to send all of it each time.
#[derive(Clone, Default, Serialize, Deserialize)]
struct Rest {
    state: Option<acp::StateUpdate>,
    title: Option<String>,
    usage: Option<TokenUsage>,
    plan: Option<MirrorPlan>,
    questions: Vec<MirrorQuestion>,
    commands: Vec<acp::AvailableCommand>,
    choices: Choices,
}

/// What the person can choose in the message box.
#[derive(Clone, Default, PartialEq, Serialize, Deserialize)]
struct Choices {
    models: Option<Vec<Model>>,
    model: Option<Model>,
    favorite_models: Vec<String>,
    options: Option<Options>,
    modes: Option<Modes>,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Options {
    options: Vec<acp::SessionConfigOption>,
    has_markdown: bool,
    is_read_only: bool,
}

/// For agents that do not have these in their options.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Modes {
    modes: Vec<acp::SessionConfigSelectOption>,
    current: acp::SessionConfigValueId,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Model {
    group: Option<String>,
    id: String,
    name: String,
    description: Option<String>,
    icon: Option<IconName>,
    is_latest: bool,
    cost: Option<String>,
    disabled: Option<String>,
}

impl Model {
    fn new(group: Option<&SharedString>, model: &AgentModelInfo) -> Self {
        Self {
            group: group.map(ToString::to_string),
            id: model.id.as_str().to_string(),
            name: model.name.to_string(),
            description: model.description.as_ref().map(ToString::to_string),
            icon: match model.icon {
                Some(AgentModelIcon::Named(icon)) => Some(icon),
                _ => None,
            },
            is_latest: model.is_latest,
            cost: model.cost.as_ref().map(ToString::to_string),
            disabled: model.disabled.as_ref().map(|reason| reason.0.to_string()),
        }
    }

    fn info(&self) -> AgentModelInfo {
        AgentModelInfo {
            id: AgentModelId::new(self.id.clone()),
            name: self.name.clone().into(),
            description: self.description.clone().map(Into::into),
            icon: self.icon.map(AgentModelIcon::Named),
            is_latest: self.is_latest,
            cost: self.cost.clone().map(Into::into),
            disabled: self.disabled.clone().map(DisabledReason::new),
        }
    }
}

// The PC where the chat runs.

/// A chat of this PC that the other PC looks at.
pub(super) struct ShownThere {
    /// Keeps the chat open here.
    _view: Entity<ConversationView>,
    /// Reopening a chat waits until nobody uses the thread.
    thread: WeakEntity<AcpThread>,
    number: u64,
    is_everything: bool,
    changed: BTreeSet<usize>,
    known_entries: usize,
    error: Option<String>,
    models: Models,
    /// The models have to be read again.
    has_other_models: bool,
    zed_agent: Option<ZedAgentChoices>,
    wake: mpsc::UnboundedSender<()>,
    changes: Changes,
    _reopened: Subscription,
    _telling: Task<()>,
}

#[derive(Clone, Default, PartialEq)]
struct Models {
    all: Option<Vec<Model>>,
    selected: Option<Model>,
    favorites: Vec<String>,
}

/// To notice that something else was chosen. The Zed Agent does not tell what
/// changed.
#[derive(PartialEq)]
struct ZedAgentChoices {
    options: Vec<acp::SessionConfigOption>,
    model: Option<String>,
}

impl ZedAgentChoices {
    fn of(thread: &agent::Thread, cx: &App) -> Self {
        Self {
            options: zed_agent_options::options(thread, cx),
            model: thread
                .model()
                .map(|model| format!("{}/{}", model.provider_id().0, model.id().0)),
        }
    }
}

struct Changes {
    _subscriptions: Vec<Subscription>,
    _models: Task<()>,
}

impl ShownThere {
    fn wake(&self) {
        // The receiver only ends together with this.
        self.wake.unbounded_send(()).ok();
    }

    /// Nothing when the chat is being opened again.
    fn news(&mut self, chat: &str, cx: &App) -> Option<News> {
        let thread = self.thread.upgrade()?;
        let thread = thread.read(cx);
        let count = thread.entries().len();
        if self.is_everything {
            self.changed = (0..count).collect();
        } else {
            self.changed.extend(self.known_entries..count);
        }
        self.known_entries = count;
        let entries = std::mem::take(&mut self.changed)
            .into_iter()
            .map(|index| (index, thread.mirror_entry(index, cx)))
            .filter(|(_, items)| !items.is_empty())
            .collect();
        self.number += 1;
        let state = match (thread.foreground_state(), &self.error) {
            (Some(acp::StateUpdate::Running(_) | acp::StateUpdate::RequiresAction(_)), _)
            | (_, None) => thread.foreground_state().cloned(),
            (_, Some(error)) => Some(acp::StateUpdate::Idle(
                acp::IdleStateUpdate::new().stop_reason(acp::StopReason::Error(
                    acp::ErrorStopReason::new().error(acp::Error::new(-32000, error.clone())),
                )),
            )),
        };
        Some(News {
            chat: chat.to_string(),
            number: self.number,
            is_everything: std::mem::take(&mut self.is_everything),
            entries,
            rest: Rest {
                state,
                title: thread.title().map(|title| title.to_string()),
                usage: thread.token_usage().cloned(),
                plan: thread.mirror_plan(cx),
                questions: thread.mirror_questions(),
                commands: thread.available_commands().to_vec(),
                choices: Choices {
                    models: self.models.all.clone(),
                    model: self.models.selected.clone(),
                    favorite_models: self.models.favorites.clone(),
                    options: read_options(thread, cx),
                    modes: thread
                        .connection()
                        .session_modes(thread.session_id(), cx)
                        .map(|modes| Modes {
                            modes: modes.all_modes(),
                            current: modes.current_mode(),
                        }),
                },
            },
        })
    }
}

fn zed_agent_thread(thread: &AcpThread, cx: &App) -> Option<Entity<agent::Thread>> {
    thread
        .connection()
        .clone()
        .downcast::<agent::NativeAgentConnection>()?
        .thread(thread.session_id(), cx)
}

fn read_options(thread: &AcpThread, cx: &App) -> Option<Options> {
    if let Some(thread) = zed_agent_thread(thread, cx) {
        return Some(Options {
            options: zed_agent_options::options(thread.read(cx), cx),
            has_markdown: false,
            is_read_only: false,
        });
    }
    let options = thread
        .connection()
        .session_config_options(thread.session_id(), cx)?;
    Some(Options {
        options: options.config_options(),
        has_markdown: options.description_format() == AgentDescriptionFormat::Markdown,
        is_read_only: options.is_read_only(),
    })
}

/// Opens a chat in the agent panel of its project, without showing it.
async fn open_here(
    sync: &Entity<PcSync>,
    chat: &str,
    cx: &mut AsyncApp,
) -> Result<(Entity<ConversationView>, Entity<AcpThread>)> {
    let view = match sync.read_with(cx, |sync, cx| sync.open_view(chat, cx)) {
        Some(view) => view,
        None => {
            let metadata = cx
                .update(|cx| metadata_of(chat, cx))
                .context("this PC does not have this chat yet")?;
            let (panel, window) = panel_for(metadata.folder_paths().clone(), cx).await?;
            let agent = Agent::from(metadata.agent_id.clone());
            window.update(cx, |_, window, cx| {
                panel.update(cx, |panel, cx| {
                    panel.load_thread_in_background(agent, metadata.thread_id, window, cx)
                })
            })?
        }
    };
    let thread = opened(&view, cx).await?;
    let is_elsewhere = thread.read_with(cx, |thread, _| is_elsewhere(thread));
    anyhow::ensure!(!is_elsewhere, "this chat does not run here");
    Ok((view, thread))
}

async fn show_there(sync: Entity<PcSync>, chat: String, cx: &mut AsyncApp) -> Result<News> {
    let (view, thread) = open_here(&sync, &chat, cx).await?;
    let models = read_models(&thread, cx).await;
    sync.update(cx, |sync, cx| {
        let reopened = cx.observe(&view, {
            let chat = chat.clone();
            move |sync, view, cx| {
                let Some(thread) = view.read(cx).root_thread(cx) else {
                    return;
                };
                if let Some(shown) = sync.shown_there.get_mut(&chat)
                    && shown.thread != thread.downgrade()
                    && !is_elsewhere(thread.read(cx))
                {
                    shown.thread = thread.downgrade();
                    shown.changes = follow(&chat, &thread, cx);
                    shown.is_everything = true;
                    shown.has_other_models = true;
                    shown.wake();
                }
            }
        });
        let (wake, woken) = mpsc::unbounded();
        let error = sync
            .shown_there
            .remove(&chat)
            .and_then(|before| before.error);
        let mut shown = ShownThere {
            _view: view,
            thread: thread.downgrade(),
            number: 0,
            is_everything: true,
            changed: Default::default(),
            known_entries: 0,
            error,
            models,
            has_other_models: false,
            zed_agent: zed_agent_thread(thread.read(cx), cx)
                .map(|thread| ZedAgentChoices::of(thread.read(cx), cx)),
            wake,
            changes: follow(&chat, &thread, cx),
            _reopened: reopened,
            _telling: tell(chat.clone(), woken, cx),
        };
        let news = shown.news(&chat, cx).context("the chat was closed")?;
        sync.shown_there.insert(chat, shown);
        Ok(news)
    })
}

fn follow(chat: &str, thread: &Entity<AcpThread>, cx: &mut Context<PcSync>) -> Changes {
    let chat = chat.to_string();
    let mut subscriptions = vec![
        cx.subscribe(thread, {
            let chat = chat.clone();
            move |sync, _, event, _| {
                if let Some(shown) = sync.shown_there.get_mut(&chat) {
                    match event {
                        AcpThreadEvent::EntryUpdated(index) => {
                            shown.changed.insert(*index);
                        }
                        AcpThreadEvent::EntriesRemoved(_) => shown.is_everything = true,
                        _ => {}
                    }
                    shown.wake();
                }
            }
        }),
        // The names of profiles and the favorite models.
        cx.observe_global::<SettingsStore>({
            let chat = chat.clone();
            move |sync, _| sync.has_other_models(&chat)
        }),
    ];
    if let Some(zed_agent) = zed_agent_thread(thread.read(cx), cx) {
        let chat = chat.clone();
        subscriptions.push(cx.observe(&zed_agent, move |sync, zed_agent, cx| {
            if !sync.shown_there.contains_key(&chat) {
                return;
            }
            let choices = Some(ZedAgentChoices::of(zed_agent.read(cx), cx));
            if let Some(shown) = sync.shown_there.get_mut(&chat)
                && shown.zed_agent != choices
            {
                shown.zed_agent = choices;
                shown.has_other_models = true;
                shown.wake();
            }
        }));
    }
    let session = thread.read(cx).session_id().clone();
    let changes = thread
        .read(cx)
        .connection()
        .model_selector(&session)
        .and_then(|selector| selector.watch(cx));
    Changes {
        _subscriptions: subscriptions,
        _models: cx.spawn(async move |this, cx| {
            let Some(mut changes) = changes else {
                return;
            };
            while changes.recv().await.is_ok() {
                if this
                    .update(cx, |sync, _| sync.has_other_models(&chat))
                    .is_err()
                {
                    return;
                }
            }
        }),
    }
}

/// Sends news about a chat until the other PC is gone.
fn tell(
    chat: String,
    mut woken: mpsc::UnboundedReceiver<()>,
    cx: &mut Context<PcSync>,
) -> Task<()> {
    cx.spawn(async move |this, cx| {
        loop {
            let has_terminal = this
                .update(cx, |this, cx| {
                    let Some(shown) = this.shown_there.get_mut(&chat) else {
                        return false;
                    };
                    // A terminal does not tell the chat that it has new lines.
                    let Some(thread) = shown.thread.upgrade() else {
                        return false;
                    };
                    let working: Vec<usize> = thread
                        .read(cx)
                        .entries()
                        .iter()
                        .enumerate()
                        .rev()
                        .take(20)
                        .filter(|(_, entry)| {
                            matches!(entry, AgentThreadEntry::ToolCall(_))
                                && entry
                                    .terminals()
                                    .any(|terminal| terminal.read(cx).output().is_none())
                        })
                        .map(|(index, _)| index)
                        .collect();
                    let has_terminal = !working.is_empty();
                    shown.changed.extend(working);
                    has_terminal
                })
                .unwrap_or(false);
            if has_terminal {
                let timer = cx.background_executor().timer(TERMINAL_CHECK);
                futures::select_biased! {
                    event = woken.next() => if event.is_none() { return },
                    _ = timer.fuse() => {}
                }
            } else if woken.next().await.is_none() {
                return;
            }
            cx.background_executor().timer(TIME_BETWEEN_NEWS).await;
            while woken.try_recv().is_ok() {}
            let other_models = this
                .update(cx, |this, _| {
                    let shown = this.shown_there.get_mut(&chat)?;
                    std::mem::take(&mut shown.has_other_models).then(|| shown.thread.upgrade())?
                })
                .ok()
                .flatten();
            if let Some(thread) = other_models {
                let models = read_models(&thread, cx).await;
                this.update(cx, |this, _| {
                    if let Some(shown) = this.shown_there.get_mut(&chat) {
                        shown.models = models;
                    }
                })
                .ok();
            }
            let Ok((link, news)) = this.update(cx, |this, cx| {
                let shown = this.shown_there.get_mut(&chat);
                let news = shown.and_then(|shown| shown.news(&chat, cx));
                (this.link.clone(), news)
            }) else {
                return;
            };
            let Some(news) = news else {
                continue;
            };
            match ask::<bool>(&link, Ask::News(Box::new(news)), cx).await {
                Ok(true) => {}
                Ok(false) => {
                    this.update(cx, |this, _| {
                        if let Some(shown) = this.shown_there.get_mut(&chat) {
                            shown.is_everything = true;
                            shown.wake();
                        }
                    })
                    .ok();
                }
                Err(error) => {
                    // The other PC asks again when it is back.
                    log::debug!("my pcs: {chat} is not shown any more: {error:#}");
                    let this = this.clone();
                    let chat = chat.clone();
                    // This task is in there, so not while it still runs.
                    cx.update(|cx| {
                        cx.defer(move |cx| {
                            this.update(cx, |this, _| this.shown_there.remove(&chat))
                                .ok();
                        });
                    });
                    return;
                }
            }
        }
    })
}

async fn read_models(thread: &Entity<AcpThread>, cx: &mut AsyncApp) -> Models {
    let reading = cx.update(|cx| {
        let session = thread.read(cx).session_id().clone();
        let selector = thread.read(cx).connection().model_selector(&session)?;
        let mut favorites: Vec<String> = selector
            .favorite_model_ids(cx)
            .iter()
            .map(ToString::to_string)
            .collect();
        favorites.sort();
        Some((
            selector.list_models(cx),
            selector.selected_model(cx),
            favorites,
        ))
    });
    let Some((all, selected, favorites)) = reading else {
        return Models::default();
    };
    let all = match all.await.log_err() {
        Some(AgentModelList::Flat(models)) => {
            models.iter().map(|model| Model::new(None, model)).collect()
        }
        Some(AgentModelList::Grouped(groups)) => groups
            .iter()
            .flat_map(|(group, models)| {
                models.iter().map(|model| Model::new(Some(&group.0), model))
            })
            .collect(),
        None => Vec::new(),
    };
    let selected = selected.await.log_err();
    Models {
        all: Some(all),
        selected: selected.map(|model| Model::new(None, &model)),
        favorites,
    }
}

async fn send_here(
    sync: Entity<PcSync>,
    chat: String,
    content: serde_json::Value,
    cx: &mut AsyncApp,
) -> Result<acp::MessageId> {
    let content = sync.read_with(cx, |sync, _| with_local_paths(content, &sync.folders));
    let content: Vec<acp::ContentBlock> = serde_json::from_value(content)?;
    let (_, thread) = open_here(&sync, &chat, cx).await?;
    let before = thread.read_with(cx, |thread, _| thread.entries().len());
    let submission = thread.update(cx, |thread, cx| thread.send(content, cx));
    cx.update(|cx| {
        if let Some(metadata) = metadata_of(&chat, cx) {
            ThreadMetadataStore::global(cx).update(cx, |store, cx| {
                store.update_interacted_at(&metadata.thread_id, chrono::Utc::now(), cx)
            });
        }
    });
    let submitting = sync.update(cx, |sync, cx| {
        if let Some(shown) = sync.shown_there.get_mut(&chat) {
            shown.error = None;
        }
        cx.spawn({
            let chat = chat.clone();
            async move |this, cx| {
                let error = submission.await.err().map(|error| format!("{error:#}"));
                this.update(cx, |this, _| {
                    if let Some(shown) = this.shown_there.get_mut(&chat) {
                        shown.error = error.clone();
                        shown.wake();
                    }
                })
                .ok();
                error
            }
        })
        .shared()
    });
    // The person's message has the place that it got here as its id.
    for _ in 0..100 {
        let index = thread.read_with(cx, |thread, _| {
            thread
                .entries()
                .iter()
                .enumerate()
                .skip(before)
                .find(|(_, entry)| entry.user_message().is_some())
                .map(|(index, _)| index)
        });
        if let Some(index) = index {
            // It has to go on after this answer.
            sync.update(cx, |_, cx| {
                cx.spawn(async move |_, _| submitting.await).detach();
            });
            return Ok(mirrored_user_message_id(index));
        }
        if let Some(Some(error)) = submitting.clone().now_or_never() {
            return Err(anyhow!("{error}"));
        }
        cx.background_executor()
            .timer(Duration::from_millis(50))
            .await;
    }
    sync.update(cx, |_, cx| {
        cx.spawn(async move |_, _| submitting.await).detach();
    });
    Ok(acp::MessageId::new("not-shown"))
}

async fn new_here(
    sync: Entity<PcSync>,
    agent_id: String,
    project: Vec<ProjectFolder>,
    cx: &mut AsyncApp,
) -> Result<String> {
    let paths = local_paths(&sync, project, true, cx).await?;
    let (panel, window) = panel_for(paths, cx).await?;
    let view = window
        .update(cx, |_, window, cx| {
            panel.update(cx, |panel, cx| {
                let thread_id = panel.create_thread_with_options(
                    CreateThreadOptions {
                        agent: Some(Agent::from(AgentId::new(agent_id.clone()))),
                        ..Default::default()
                    },
                    agent_ui::AgentThreadSource::AgentPanel,
                    window,
                    cx,
                );
                panel.conversation_view_for_id(&thread_id, cx).cloned()
            })
        })?
        .context("the chat did not open")?;
    let thread = opened(&view, cx).await?;
    let session = thread.read_with(cx, |thread, _| thread.session_id().0.to_string());
    sync.update(cx, |sync, cx| {
        let place = sync.link.read(cx).this_pc();
        sync.new_chats.insert(chat_id(&agent_id, &session), place);
    });
    Ok(session)
}

// The PC that shows the chat.

/// A chat that runs on the other PC and is open on this one.
#[derive(Default)]
pub(super) struct ShownHere {
    threads: Vec<ShownThread>,
    number: u64,
    /// The connection was lost while the chat was working. What is on the screen
    /// is newer than what this PC has, so it stays.
    is_frozen: bool,
    /// Shows something that is not in the copy of this PC yet.
    is_newer: bool,
}

struct ShownThread {
    thread: WeakEntity<AcpThread>,
    choices: Rc<RefCell<Choices>>,
    changed: Rc<RefCell<watch::Sender<()>>>,
    questions: BTreeMap<String, OpenQuestion>,
    state: Option<acp::StateUpdate>,
    /// About the lost connection.
    notice: Option<usize>,
    plan: Option<MirrorPlan>,
    commands: Vec<acp::AvailableCommand>,
    _released: Subscription,
}

struct OpenQuestion {
    question: MirroredQuestion,
    _answering: Task<()>,
}

pub(super) struct ChatElsewhere {
    sync: WeakEntity<PcSync>,
    chat: String,
    agent_id: AgentId,
    choices: Rc<RefCell<Choices>>,
    changed: Rc<RefCell<watch::Sender<()>>>,
    changes: RefCell<watch::Receiver<()>>,
}

pub(super) fn is_elsewhere(thread: &AcpThread) -> bool {
    thread
        .connection()
        .clone()
        .downcast::<ChatElsewhere>()
        .is_some()
}

impl ShownThread {
    fn apply(
        &mut self,
        news: &News,
        link: &Entity<PcLink>,
        cx: &mut Context<PcSync>,
    ) -> Result<()> {
        let Some(thread) = self.thread.upgrade() else {
            return Ok(());
        };
        let rest = &news.rest;
        thread.update(cx, |thread, cx| {
            if let Some(notice) = self.notice.take() {
                thread.dismiss_notice(notice, cx);
            }
            let closed: Vec<String> = self
                .questions
                .keys()
                .filter(|id| !rest.questions.iter().any(|question| question.id == **id))
                .cloned()
                .collect();
            for id in closed {
                if let Some(OpenQuestion {
                    question,
                    _answering,
                }) = self.questions.remove(&id)
                {
                    // Or closing it would answer it on the other PC.
                    drop(_answering);
                    thread.close_mirror_question(question, cx);
                }
            }
            if news.is_everything {
                for (_, open) in std::mem::take(&mut self.questions) {
                    drop(open._answering);
                    thread.close_mirror_question(open.question, cx);
                }
                thread.clear_mirror(cx);
            }
            for (_, items) in &news.entries {
                for item in items {
                    thread.apply_mirror_item(item.clone(), cx)?;
                }
            }
            if self.plan != rest.plan {
                self.plan = rest.plan.clone();
                thread.apply_mirror_plan(rest.plan.clone(), cx);
            }
            if let Some(title) = &rest.title
                && thread.title().as_deref() != Some(title.as_str())
            {
                thread.update_session_info(acp::SessionInfoUpdate::new().title(title.clone()), cx);
            }
            if thread.token_usage() != rest.usage.as_ref() {
                thread.update_token_usage(rest.usage.clone(), cx);
            }
            if self.commands != rest.commands {
                self.commands = rest.commands.clone();
                thread.update_available_commands(rest.commands.clone(), cx);
            }
            for question in &rest.questions {
                if self.questions.contains_key(&question.id) {
                    continue;
                }
                let id = question.id.clone();
                let (shown, answer) = thread.ask_mirror_question(question.clone(), cx)?;
                let link = link.clone();
                let chat = news.chat.clone();
                self.questions.insert(
                    id.clone(),
                    OpenQuestion {
                        question: shown,
                        _answering: cx.spawn(async move |_, cx| {
                            let answer = answer.await;
                            ask::<()>(
                                &link,
                                Ask::Answer {
                                    chat,
                                    question: id,
                                    answer,
                                },
                                cx,
                            )
                            .await
                            .log_err();
                        }),
                    },
                );
            }
            let state = rest
                .state
                .clone()
                .unwrap_or_else(|| acp::StateUpdate::Idle(acp::IdleStateUpdate::new()));
            if self.state.as_ref() != Some(&state) {
                self.state = Some(state.clone());
                thread.update_session_state(state, cx)?;
            }
            anyhow::Ok(())
        })?;
        if *self.choices.borrow() != rest.choices {
            *self.choices.borrow_mut() = rest.choices.clone();
            // Nobody listens when the chat has no choices.
            self.changed.borrow_mut().send(()).ok();
            thread.update(cx, |_, cx| {
                if let Some(options) = &rest.choices.options {
                    cx.emit(AcpThreadEvent::ConfigOptionsUpdated(
                        options.options.clone(),
                    ));
                }
                if let Some(modes) = &rest.choices.modes {
                    cx.emit(AcpThreadEvent::ModeUpdated(modes.current.clone()));
                }
            });
        }
        Ok(())
    }
}

impl ChatElsewhere {
    fn link(&self, cx: &App) -> Result<Entity<PcLink>> {
        let sync = self.sync.upgrade().context("Zed is closing")?;
        let sync = sync.read(cx);
        if !sync.is_connected(cx) {
            let other = other_pc(sync.link.read(cx).this_pc()).lowercase();
            anyhow::bail!("The {other} is not connected, and this chat runs there.");
        }
        Ok(sync.link.clone())
    }

    fn ask<T: serde::de::DeserializeOwned + Send + 'static>(
        &self,
        question: Ask,
        cx: &App,
    ) -> Task<Result<T>> {
        let link = match self.link(cx) {
            Ok(link) => link,
            Err(error) => return Task::ready(Err(error)),
        };
        cx.spawn(async move |cx| ask(&link, question, cx).await)
    }
}

impl AgentConnection for ChatElsewhere {
    fn agent_id(&self) -> AgentId {
        self.agent_id.clone()
    }

    fn telemetry_id(&self) -> SharedString {
        "my-other-pc".into()
    }

    fn new_session(
        self: Rc<Self>,
        _: Entity<project::Project>,
        _: PathList,
        _: &mut App,
    ) -> Task<Result<Entity<AcpThread>>> {
        Task::ready(Err(anyhow!("this connection is for one chat")))
    }

    fn supports_load_session(&self) -> bool {
        true
    }

    fn load_session(
        self: Rc<Self>,
        session_id: acp::SessionId,
        project: Entity<project::Project>,
        work_dirs: PathList,
        title: Option<SharedString>,
        cx: &mut App,
    ) -> Task<Result<Entity<AcpThread>>> {
        cx.spawn(async move |cx| {
            // Before asking, because more news can come right after the answer.
            self.sync.update(cx, |sync, _| {
                sync.shown_here.entry(self.chat.clone()).or_default();
            })?;
            let showing = cx.update(|cx| {
                self.ask::<News>(
                    Ask::Show {
                        chat: self.chat.clone(),
                    },
                    cx,
                )
            });
            let news = match showing.await {
                Ok(news) => news,
                Err(error) => {
                    self.sync
                        .update(cx, |sync, cx| sync.chat_closed_here(&self.chat, cx))?;
                    return Err(error);
                }
            };
            let sync = self.sync.upgrade().context("Zed is closing")?;
            cx.update(|cx| {
                let action_log = cx.new(|_| ActionLog::new(project.clone()));
                let capabilities = acp::PromptCapabilities::new()
                    .image(acp::PromptImageCapabilities::new())
                    .embedded_context(acp::PromptEmbeddedContextCapabilities::new());
                let thread = cx.new(|cx| {
                    AcpThread::new(
                        None,
                        title,
                        Some(work_dirs),
                        self.clone(),
                        project,
                        action_log,
                        session_id,
                        watch::Receiver::constant(capabilities),
                        cx,
                    )
                });
                sync.update(cx, |sync, cx| {
                    let released = cx.observe_release(&thread, {
                        let chat = self.chat.clone();
                        move |sync, _, cx| sync.chat_closed_here(&chat, cx)
                    });
                    let shown = sync.shown_here.entry(self.chat.clone()).or_default();
                    shown.threads.push(ShownThread {
                        thread: thread.downgrade(),
                        choices: self.choices.clone(),
                        changed: self.changed.clone(),
                        questions: BTreeMap::new(),
                        state: None,
                        notice: None,
                        plan: None,
                        commands: Vec::new(),
                        _released: released,
                    });
                    sync.apply_news(news, cx)
                })?;
                Ok(thread)
            })
        })
    }

    fn auth_methods(&self) -> &[acp::AuthMethod] {
        &[]
    }

    fn authenticate(&self, _: acp::AuthMethodId, _: &mut App) -> Task<Result<()>> {
        Task::ready(Err(anyhow!("sign in on the other PC")))
    }

    fn receipt_submissions(
        &self,
        _: &acp::SessionId,
        _: &App,
    ) -> Option<Rc<dyn ReceiptSessionSubmissions>> {
        Some(Rc::new(SendElsewhere {
            sync: self.sync.clone(),
            chat: self.chat.clone(),
        }))
    }

    fn cancel(&self, _: &acp::SessionId, cx: &mut App) -> Result<()> {
        self.link(cx)?;
        self.ask::<()>(
            Ask::Stop {
                chat: self.chat.clone(),
            },
            cx,
        )
        .detach_and_log_err(cx);
        Ok(())
    }

    fn model_selector(&self, _: &acp::SessionId) -> Option<Rc<dyn AgentModelSelector>> {
        self.choices.borrow().models.as_ref()?;
        Some(Rc::new(ModelsElsewhere {
            chat: self.copy(),
            is_for_this_chat: Cell::new(false),
        }))
    }

    fn session_modes(&self, _: &acp::SessionId, _: &App) -> Option<Rc<dyn AgentSessionModes>> {
        self.choices.borrow().modes.as_ref()?;
        Some(Rc::new(ModesElsewhere(self.copy())))
    }

    fn session_config_options(
        &self,
        _: &acp::SessionId,
        _: &App,
    ) -> Option<Rc<dyn AgentSessionConfigOptions>> {
        self.choices.borrow().options.as_ref()?;
        Some(Rc::new(OptionsElsewhere(self.copy())))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn std::any::Any> {
        self
    }
}

impl ChatElsewhere {
    fn new(sync: WeakEntity<PcSync>, chat: String, agent_id: AgentId) -> Self {
        let (changed, changes) = watch::channel(());
        Self {
            sync,
            chat,
            agent_id,
            choices: Default::default(),
            changed: Rc::new(RefCell::new(changed)),
            changes: RefCell::new(changes),
        }
    }

    fn copy(&self) -> Self {
        Self {
            sync: self.sync.clone(),
            chat: self.chat.clone(),
            agent_id: self.agent_id.clone(),
            choices: self.choices.clone(),
            changed: self.changed.clone(),
            changes: RefCell::new(self.changes.borrow().clone()),
        }
    }
}

struct SendElsewhere {
    sync: WeakEntity<PcSync>,
    chat: String,
}

impl ReceiptSessionSubmissions for SendElsewhere {
    fn submit(
        &self,
        content: Vec<acp::ContentBlock>,
        cx: &mut Context<AcpThread>,
    ) -> ReceiptSubmission {
        let sync = self.sync.clone();
        let chat = self.chat.clone();
        let sending: Task<Result<acp::PromptResponse>> = cx.spawn(async move |_, cx| {
            let sync = sync.upgrade().context("Zed is closing")?;
            // A short break in the connection is no reason to refuse a message.
            for _ in 0..50 {
                if sync.read_with(cx, |sync, cx| sync.is_connected(cx)) {
                    break;
                }
                cx.background_executor()
                    .timer(Duration::from_millis(100))
                    .await;
            }
            let (link, content) = sync.read_with(cx, |sync, cx| {
                let other = other_pc(sync.link.read(cx).this_pc()).lowercase();
                anyhow::ensure!(
                    sync.is_connected(cx),
                    "The {other} is not connected, and this chat runs there. Your message was not \
                     sent."
                );
                let content = serde_json::to_value(&content)?;
                anyhow::Ok((sync.link.clone(), with_shared_paths(content, &sync.folders)))
            })?;
            let id = ask::<acp::MessageId>(&link, Ask::Send { chat, content }, cx).await?;
            Ok(acp::PromptResponse::new(id))
        });
        sending.into()
    }
}

struct ModelsElsewhere {
    chat: ChatElsewhere,
    /// For the next model that the person chooses.
    is_for_this_chat: Cell<bool>,
}

impl AgentModelSelector for ModelsElsewhere {
    fn list_models(&self, _: &mut App) -> Task<Result<AgentModelList>> {
        let choices = self.chat.choices.borrow();
        let models = choices.models.as_deref().unwrap_or_default();
        if models.iter().all(|model| model.group.is_none()) {
            return Task::ready(Ok(AgentModelList::Flat(
                models.iter().map(Model::info).collect(),
            )));
        }
        let mut groups = collections::IndexMap::default();
        for model in models {
            let group: SharedString = model.group.clone().unwrap_or_default().into();
            groups
                .entry(acp_thread::AgentModelGroupName(group))
                .or_insert_with(Vec::new)
                .push(model.info());
        }
        Task::ready(Ok(AgentModelList::Grouped(groups)))
    }

    fn select_model(&self, model: AgentModelId, cx: &mut App) -> Task<Result<()>> {
        self.chat.ask(
            Ask::SelectModel {
                chat: self.chat.chat.clone(),
                model: model.as_str().to_string(),
                is_for_this_chat: self.is_for_this_chat.take(),
            },
            cx,
        )
    }

    fn mark_thread_only(&self, _: &mut App) {
        self.is_for_this_chat.set(true);
    }

    fn favorite_model_ids(&self, _: &mut App) -> HashSet<AgentModelId> {
        self.chat
            .choices
            .borrow()
            .favorite_models
            .iter()
            .cloned()
            .map(AgentModelId::from)
            .collect()
    }

    fn toggle_favorite_model(&self, model: AgentModelId, is_favorite: bool, cx: &App) {
        self.chat
            .ask::<()>(
                Ask::SetFavoriteModel {
                    chat: self.chat.chat.clone(),
                    model: model.as_str().to_string(),
                    is_favorite,
                },
                cx,
            )
            .detach_and_log_err(cx);
    }

    fn selected_model(&self, _: &mut App) -> Task<Result<AgentModelInfo>> {
        Task::ready(
            self.chat
                .choices
                .borrow()
                .model
                .as_ref()
                .map(Model::info)
                .context("the other PC has no model for this chat"),
        )
    }

    fn watch(&self, _: &mut App) -> Option<watch::Receiver<()>> {
        Some(self.chat.changes.borrow().clone())
    }
}

struct OptionsElsewhere(ChatElsewhere);

impl AgentSessionConfigOptions for OptionsElsewhere {
    fn config_options(&self) -> Vec<acp::SessionConfigOption> {
        let choices = self.0.choices.borrow();
        let options = choices.options.as_ref();
        options.map_or_else(Vec::new, |options| options.options.clone())
    }

    fn description_format(&self) -> AgentDescriptionFormat {
        match &self.0.choices.borrow().options {
            Some(options) if options.has_markdown => AgentDescriptionFormat::Markdown,
            _ => AgentDescriptionFormat::PlainText,
        }
    }

    fn is_read_only(&self) -> bool {
        let choices = self.0.choices.borrow();
        choices
            .options
            .as_ref()
            .is_some_and(|options| options.is_read_only)
    }

    fn set_config_option(
        &self,
        id: acp::SessionConfigId,
        value: acp::SessionConfigOptionValue,
        cx: &mut App,
    ) -> Task<Result<Vec<acp::SessionConfigOption>>> {
        self.0.ask(
            Ask::SetOption {
                chat: self.0.chat.clone(),
                id,
                value,
            },
            cx,
        )
    }

    fn watch(&self, _: &mut App) -> Option<watch::Receiver<()>> {
        Some(self.0.changes.borrow().clone())
    }
}

struct ModesElsewhere(ChatElsewhere);

impl AgentSessionModes for ModesElsewhere {
    fn current_mode(&self) -> acp::SessionConfigValueId {
        let choices = self.0.choices.borrow();
        let modes = choices.modes.as_ref();
        modes.map_or_else(
            || acp::SessionConfigValueId::new(""),
            |modes| modes.current.clone(),
        )
    }

    fn all_modes(&self) -> Vec<acp::SessionConfigSelectOption> {
        let choices = self.0.choices.borrow();
        let modes = choices.modes.as_ref();
        modes.map_or_else(Vec::new, |modes| modes.modes.clone())
    }

    fn set_mode(&self, mode: acp::SessionConfigValueId, cx: &mut App) -> Task<Result<()>> {
        self.0.ask(
            Ask::SetMode {
                chat: self.0.chat.clone(),
                mode,
            },
            cx,
        )
    }
}

// Both.

pub fn other_pc(pc: PcKind) -> PcKind {
    match pc {
        PcKind::Laptop => PcKind::Desktop,
        PcKind::Desktop => PcKind::Laptop,
    }
}

async fn ask<T: serde::de::DeserializeOwned + Send + 'static>(
    link: &Entity<PcLink>,
    question: Ask,
    cx: &mut AsyncApp,
) -> Result<T> {
    let background = cx.background_executor().clone();
    let body = background.spawn(async move { pack(&question) }).await?;
    let answer = link_request(link, LIVE, body, cx).await?;
    background.spawn(async move { unpack(&answer) }).await
}

/// Files that a message points to have another path on the other PC.
fn with_shared_paths(value: serde_json::Value, folders: &KnownFolders) -> serde_json::Value {
    let mut changes: Vec<(String, String)> = Vec::new();
    for (key, path) in folders.iter() {
        let shared = format!("{{zed-project {key}}}");
        let path = path.to_string_lossy();
        let with_slashes = path.replace('\\', "/");
        // As it is in a link.
        changes.push((with_slashes.replace(' ', "%20"), shared.clone()));
        changes.push((with_slashes, shared.clone()));
        changes.push((path.into_owned(), shared));
    }
    // The longest first, for a project inside another one.
    changes.sort_by_key(|(path, _)| std::cmp::Reverse(path.len()));
    replace_in_text(value, &changes)
}

fn with_local_paths(value: serde_json::Value, folders: &KnownFolders) -> serde_json::Value {
    let changes: Vec<(String, String)> = folders
        .iter()
        .map(|(key, path)| {
            (
                format!("{{zed-project {key}}}"),
                path.to_string_lossy().replace('\\', "/"),
            )
        })
        .collect();
    replace_in_text(value, &changes)
}

fn replace_in_text(value: serde_json::Value, changes: &[(String, String)]) -> serde_json::Value {
    use serde_json::Value;
    match value {
        Value::String(mut text) => {
            for (from, to) in changes {
                text = replace_path(&text, from, to);
            }
            Value::String(text)
        }
        Value::Array(items) => items
            .into_iter()
            .map(|item| replace_in_text(item, changes))
            .collect(),
        Value::Object(fields) => fields
            .into_iter()
            .map(|(name, field)| (name, replace_in_text(field, changes)))
            .collect(),
        value => value,
    }
}

/// Leaves `/projects/app-two` alone when `/projects/app` is replaced.
fn replace_path(text: &str, from: &str, to: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(from) {
        let is_whole = !after
            .chars()
            .next()
            .is_some_and(|next| next.is_alphanumeric() || matches!(next, '-' | '_' | '.'));
        result.push_str(before);
        result.push_str(if is_whole { to } else { from });
        rest = after;
    }
    result.push_str(rest);
    result
}

pub(super) fn answer(
    sync: Entity<PcSync>,
    body: Vec<u8>,
    cx: &mut AsyncApp,
) -> LocalBoxFuture<'static, Result<Vec<u8>>> {
    let mut cx = cx.clone();
    async move {
        let cx = &mut cx;
        let question = cx
            .background_spawn(async move { unpack::<Ask>(&body) })
            .await?;
        match question {
            Ask::Show { chat } => {
                let news = show_there(sync, chat, cx).await?;
                cx.background_spawn(async move { pack(&news) }).await
            }
            Ask::Hide { chat } => {
                sync.update(cx, |sync, _| sync.shown_there.remove(&chat));
                pack(&())
            }
            Ask::Send { chat, content } => pack(&send_here(sync, chat, content, cx).await?),
            Ask::Stop { chat } => {
                let stopping =
                    shown_thread(&sync, &chat, cx)?.update(cx, |thread, cx| thread.cancel(cx));
                stopping.await?;
                pack(&())
            }
            Ask::Answer {
                chat,
                question,
                answer,
            } => {
                shown_thread(&sync, &chat, cx)?.update(cx, |thread, cx| {
                    thread.answer_mirror_question(&question, answer, cx)
                });
                pack(&())
            }
            Ask::SelectModel {
                chat,
                model,
                is_for_this_chat,
            } => {
                let thread = shown_thread(&sync, &chat, cx)?;
                let selecting = cx.update(|cx| {
                    let selector = model_selector(&thread, cx)?;
                    if is_for_this_chat {
                        selector.mark_thread_only(cx);
                    }
                    anyhow::Ok(selector.select_model(AgentModelId::from(model), cx))
                })?;
                selecting.await?;
                sync.update(cx, |sync, _| sync.has_other_models(&chat));
                pack(&())
            }
            Ask::SetFavoriteModel {
                chat,
                model,
                is_favorite,
            } => {
                let thread = shown_thread(&sync, &chat, cx)?;
                cx.update(|cx| {
                    model_selector(&thread, cx)?.toggle_favorite_model(
                        AgentModelId::from(model),
                        is_favorite,
                        cx,
                    );
                    anyhow::Ok(())
                })?;
                pack(&())
            }
            Ask::SetMode { chat, mode } => {
                let thread = shown_thread(&sync, &chat, cx)?;
                let setting = cx.update(|cx| {
                    let thread = thread.read(cx);
                    let modes = thread
                        .connection()
                        .session_modes(thread.session_id(), cx)
                        .context("this agent has no modes to choose")?;
                    anyhow::Ok(modes.set_mode(mode, cx))
                })?;
                setting.await?;
                sync.read_with(cx, |sync, _| {
                    if let Some(shown) = sync.shown_there.get(&chat) {
                        shown.wake();
                    }
                });
                pack(&())
            }
            Ask::SetOption { chat, id, value } => {
                let thread = shown_thread(&sync, &chat, cx)?;
                let setting = cx.update(|cx| {
                    if let Some(zed_agent) = zed_agent_thread(thread.read(cx), cx) {
                        let options = zed_agent.update(cx, |zed_agent, cx| {
                            zed_agent_options::set(zed_agent, &id, &value, cx)?;
                            anyhow::Ok(zed_agent_options::options(zed_agent, cx))
                        });
                        return anyhow::Ok(Task::ready(options));
                    }
                    let session = thread.read(cx).session_id().clone();
                    let options = thread
                        .read(cx)
                        .connection()
                        .session_config_options(&session, cx)
                        .context("this agent has nothing to choose")?;
                    anyhow::Ok(options.set_config_option(id, value, cx))
                })?;
                let options = setting.await?;
                sync.read_with(cx, |sync, _| {
                    if let Some(shown) = sync.shown_there.get(&chat) {
                        shown.wake();
                    }
                });
                pack(&options)
            }
            Ask::New { agent_id, project } => pack(&new_here(sync, agent_id, project, cx).await?),
            Ask::Place { chat, place } => {
                let is_ready = is_settled(&sync, &chat, cx).await;
                if is_ready {
                    sync.update(cx, |sync, cx| sync.place_changed(&chat, place, cx));
                }
                pack(&is_ready)
            }
            Ask::Working(chats) => {
                sync.update(cx, |sync, cx| {
                    sync.working_there = chats.into_iter().collect();
                    cx.notify();
                });
                pack(&())
            }
            Ask::LookAtGit { project } => pack(&look_at_git(&sync, project, cx).await?),
            Ask::Push { project } => pack(&push(&sync, project, cx).await?),
            Ask::Pull {
                project,
                repositories,
            } => pack(&pull(&sync, project, repositories, cx).await?),
            Ask::News(news) => pack(&sync.update(cx, |sync, cx| sync.apply_news(*news, cx))?),
        }
    }
    .boxed_local()
}

async fn look_at_git(
    sync: &Entity<PcSync>,
    project: Vec<ProjectFolder>,
    cx: &mut AsyncApp,
) -> Result<Vec<Repository>> {
    let paths = local_paths(sync, project, false, cx).await?;
    cx.background_spawn(async move { git_files::look(paths.paths()).await })
        .await
}

async fn push(
    sync: &Entity<PcSync>,
    project: Vec<ProjectFolder>,
    cx: &mut AsyncApp,
) -> Result<Vec<Repository>> {
    let paths = local_paths(sync, project, false, cx).await?;
    let from = sync.read_with(cx, |sync, cx| sync.link.read(cx).this_pc().lowercase());
    let result = cx
        .background_spawn(async move { git_files::commit_and_push(paths.paths(), from).await })
        .await;
    sync.update(cx, |sync, cx| sync.look_at_git(cx)).detach();
    result
}

async fn pull(
    sync: &Entity<PcSync>,
    project: Vec<ProjectFolder>,
    repositories: Vec<Repository>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let paths = local_paths(sync, project, false, cx).await?;
    let is_free = sync.read_with(cx, |sync, cx| {
        !sync.open_chats.iter().any(|open| {
            open.view.upgrade().is_some_and(|view| {
                view.read(cx).is_generating(cx) && !PcSync::is_shown_from_there(&view, cx)
            })
        })
    });
    cx.background_spawn(async move { git_files::pull(paths.paths(), &repositories, is_free).await })
        .await
}

fn model_selector(thread: &Entity<AcpThread>, cx: &App) -> Result<Rc<dyn AgentModelSelector>> {
    let thread = thread.read(cx);
    thread
        .connection()
        .model_selector(thread.session_id())
        .context("this agent has no models to choose")
}

fn shown_thread(sync: &Entity<PcSync>, chat: &str, cx: &mut AsyncApp) -> Result<Entity<AcpThread>> {
    sync.read_with(cx, |sync, _| sync.shown_there.get(chat)?.thread.upgrade())
        .context("this chat is not open on the other PC")
}

impl PcSync {
    pub(super) fn find_chats_elsewhere(cx: &mut Context<Self>) {
        let sync = cx.weak_entity();
        agent_ui::set_connections_elsewhere(
            move |agent_id, session, cx| {
                let chat = chat_id(agent_id.as_ref(), &session.0);
                let runs_there = sync
                    .read_with(cx, |sync, cx| sync.runs_there(&chat, cx))
                    .ok()?;
                runs_there.then(|| {
                    Rc::new(ChatElsewhere::new(sync.clone(), chat, agent_id.clone()))
                        as Rc<dyn AgentConnection>
                })
            },
            cx,
        );
    }

    fn has_other_models(&mut self, chat: &str) {
        if let Some(shown) = self.shown_there.get_mut(chat) {
            shown.has_other_models = true;
            shown.wake();
        }
    }

    /// Whether a chat is used through the other PC right now.
    fn runs_there(&self, chat: &str, cx: &App) -> bool {
        let this_pc = self.link.read(cx).this_pc();
        if !self.is_connected(cx) {
            return false;
        }
        if let Some(place) = self.new_chats.get(chat) {
            return *place != this_pc;
        }
        self.rows.get(chat).is_some_and(|row| {
            row.place.is_some_and(|place| place != this_pc)
                // Otherwise the other PC does not have the newest messages yet.
                && row.agreed.is_some()
                && row.hash == row.agreed
        })
    }

    fn apply_news(&mut self, news: News, cx: &mut Context<Self>) -> Result<bool> {
        let link = self.link.clone();
        let shown = self
            .shown_here
            .get_mut(&news.chat)
            .context("this chat is not open any more")?;
        if shown.threads.is_empty() {
            return Ok(false);
        }
        if !news.is_everything && news.number != shown.number + 1 {
            return Ok(false);
        }
        shown.number = news.number;
        shown.is_frozen = false;
        shown.is_newer |= !news.is_everything && !news.entries.is_empty();
        for thread in &mut shown.threads {
            thread.apply(&news, &link, cx)?;
        }
        Ok(true)
    }

    pub(super) fn tell_what_works(&mut self, cx: &mut Context<Self>) {
        if !self.is_connected(cx) {
            return;
        }
        let this_pc = self.link.read(cx).this_pc();
        let working: BTreeSet<String> = self
            .rows
            .iter()
            .filter(|(_, row)| row.is_busy && row.place == Some(this_pc))
            .map(|(id, _)| id.clone())
            .collect();
        if working == self.told_working {
            return;
        }
        self.told_working = working.clone();
        let link = self.link.clone();
        cx.spawn(async move |_, cx| {
            ask::<()>(&link, Ask::Working(working.into_iter().collect()), cx).await
        })
        .detach_and_log_err(cx);
    }

    pub fn works_there(&self, agent_id: &str, session: &acp::SessionId) -> bool {
        self.working_there.contains(&chat_id(agent_id, &session.0))
    }

    /// Whether the Zed Agent is busy on the other PC. It may use the model of
    /// the laptop.
    pub fn zed_agent_works_there(&self) -> bool {
        let prefix = chat_id(agent::ZED_AGENT_ID.as_ref(), "");
        self.working_there
            .iter()
            .any(|chat| chat.starts_with(&prefix))
    }

    /// Whether the messages of an open chat go to the other PC.
    pub fn runs_elsewhere(thread: &AcpThread) -> bool {
        is_elsewhere(thread)
    }

    /// The copy of this PC has everything again.
    pub(super) fn saved_here(&mut self, chat: &str) {
        if let Some(shown) = self.shown_here.get_mut(chat) {
            shown.is_newer = false;
        }
    }

    fn open_view(&self, chat: &str, cx: &App) -> Option<Entity<ConversationView>> {
        self.open_chats.iter().find_map(|open| {
            let view = open.view.upgrade()?;
            let thread = view.read(cx).root_thread(cx)?;
            let thread = thread.read(cx);
            let id = chat_id(
                thread.connection().agent_id().as_ref(),
                &thread.session_id().0,
            );
            (id == chat).then_some(view)
        })
    }

    fn chat_closed_here(&mut self, chat: &str, cx: &mut Context<Self>) {
        let Some(shown) = self.shown_here.get_mut(chat) else {
            return;
        };
        shown.threads.retain(|shown| shown.thread.is_upgradable());
        if !shown.threads.is_empty() {
            return;
        }
        self.shown_here.remove(chat);
        if self.is_connected(cx) {
            let link = self.link.clone();
            let chat = chat.to_string();
            cx.spawn(async move |_, cx| ask::<()>(&link, Ask::Hide { chat }, cx).await)
                .detach_and_log_err(cx);
        }
    }

    pub(super) fn is_shown_from_there(view: &Entity<ConversationView>, cx: &App) -> bool {
        view.read(cx)
            .root_thread(cx)
            .is_some_and(|thread| is_elsewhere(thread.read(cx)))
    }

    /// Asks for everything again after the connection was gone.
    pub(super) fn show_again(&mut self, cx: &mut Context<Self>) {
        self.shown_there.clear();
        self.told_working.clear();
        self.going_on_here = None;
        for chat in self.shown_here.keys().cloned() {
            let link = self.link.clone();
            cx.spawn(async move |this, cx| {
                let news = ask::<News>(&link, Ask::Show { chat }, cx).await?;
                this.update(cx, |this, cx| this.apply_news(news, cx))??;
                anyhow::Ok(())
            })
            .detach_and_log_err(cx);
        }
    }

    pub(super) fn connection_lost(&mut self, cx: &mut Context<Self>) {
        self.shown_there.clear();
        self.working_there.clear();
        self.going_on_here = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(BEFORE_GOING_ON_HERE).await;
            this.update(cx, |this, cx| {
                let other = other_pc(this.link.read(cx).this_pc()).lowercase();
                for shown in this.shown_here.values_mut() {
                    for shown_thread in &mut shown.threads {
                        let Some(thread) = shown_thread.thread.upgrade() else {
                            continue;
                        };
                        let is_newer = shown.is_newer;
                        thread.update(cx, |thread, cx| {
                            if thread.status() == acp_thread::ThreadStatus::Idle && !is_newer {
                                return;
                            }
                            shown.is_frozen = true;
                            let idle = acp::StateUpdate::Idle(acp::IdleStateUpdate::new());
                            shown_thread.state = Some(idle.clone());
                            thread.update_session_state(idle, cx).log_err();
                            thread.push_notice(
                                acp::Notice::new(
                                    acp::NoticeSeverity::Warning,
                                    format!(
                                        "The {other} is not connected, and this PC does not have \
                                     the end of this chat yet. It goes on when the {other} is back."
                                    ),
                                ),
                                cx,
                            );
                            shown_thread.notice = thread.notices().last().map(|(id, _)| *id);
                        });
                    }
                }
                this.going_on_here = None;
                this.open_in_the_right_place(cx);
            })
            .ok();
        }));
    }

    /// Opens every open chat again that runs on another PC than it is used from.
    pub(super) fn open_in_the_right_place(&mut self, cx: &mut Context<Self>) {
        let is_connected = self.is_connected(cx);
        for open in &self.open_chats {
            let Some(view) = open.view.upgrade() else {
                continue;
            };
            let Some(thread) = view.read(cx).root_thread(cx) else {
                continue;
            };
            let thread = thread.read(cx);
            let chat = chat_id(
                thread.connection().agent_id().as_ref(),
                &thread.session_id().0,
            );
            let is_there = is_elsewhere(thread);
            let is_frozen = self
                .shown_here
                .get(&chat)
                .is_some_and(|shown| shown.is_frozen);
            let stays = if is_there {
                let place = self.new_chats.get(&chat).copied();
                let place = place.or_else(|| self.rows.get(&chat)?.place);
                self.going_on_here.is_some()
                    || (is_connected && place != Some(self.link.read(cx).this_pc()))
            } else {
                !self.runs_there(&chat, cx)
            };
            if stays || is_frozen || view.read(cx).is_generating(cx) {
                continue;
            }
            let window = open.window;
            cx.defer(move |cx| {
                if let Some(opening) = window
                    .update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| {
                            view.replace_content(|_| Task::ready(Ok(())), window, cx)
                        })
                    })
                    .log_err()
                {
                    opening.detach_and_log_err(cx);
                }
            });
        }
    }

    fn place_changed(&mut self, chat: &str, place: PcKind, cx: &mut Context<Self>) {
        if let Some(new) = self.new_chats.get_mut(chat) {
            *new = place;
        }
        if let Some(row) = self.rows.get_mut(chat) {
            row.place = Some(place);
        }
        self.moving.remove(chat);
        self.shown_there.remove(chat);
        if let Some(shown) = self.shown_here.get_mut(chat) {
            shown.is_frozen = false;
        }
        self.save(cx);
        self.open_in_the_right_place(cx);
        cx.notify();
    }

    /// Lets a chat run on the other PC, or back on this one. Waits for an agent
    /// that is still working.
    pub fn move_chat(
        &mut self,
        view: Entity<ConversationView>,
        window: AnyWindowHandle,
        place: PcKind,
        files: Files,
        cx: &mut Context<Self>,
    ) -> Task<Result<Moved>> {
        if !self.is_connected(cx) {
            return Task::ready(Err(anyhow!("the other PC is not connected")));
        }
        let Some(thread) = view.read(cx).root_thread(cx) else {
            return Task::ready(Err(anyhow!("this chat is not open yet")));
        };
        let (agent_id, session, is_empty) = {
            let thread = thread.read(cx);
            (
                thread.connection().agent_id(),
                thread.session_id().clone(),
                thread.entries().is_empty(),
            )
        };
        let chat = chat_id(agent_id.as_ref(), &session.0);
        self.moving.insert(chat.clone(), place);
        cx.notify();
        let this_pc = self.link.read(cx).this_pc();
        cx.spawn(async move |this, cx| {
            let sync = this.upgrade().context("Zed is closing")?;
            let moving = Moving {
                view,
                window,
                agent_id,
                chat: chat.clone(),
                is_empty,
                place,
                this_pc,
            };
            let result = moving.run(&sync, files, cx).await;
            sync.update(cx, |sync, cx| {
                sync.moving.remove(&chat);
                cx.notify();
            });
            result
        })
    }

    /// Lets a chat run on the other PC, without looking at its files.
    pub fn hand_over(
        &mut self,
        agent_id: &str,
        session: &acp::SessionId,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let chat = chat_id(agent_id, &session.0);
        let place = other_pc(self.link.read(cx).this_pc());
        self.moving.insert(chat.clone(), place);
        cx.notify();
        cx.spawn(async move |this, cx| {
            let sync = this.upgrade().context("Zed is closing")?;
            let timer = cx.background_executor().timer(MAX_HANDING_OVER_TIME);
            let moving = move_when_ready(&sync, &chat, place, cx);
            let result = futures::select_biased! {
                result = moving.fuse() => result,
                _ = timer.fuse() => Err(anyhow!("this chat still works")),
            };
            sync.update(cx, |sync, cx| {
                sync.moving.remove(&chat);
                cx.notify();
            });
            result
        })
    }

    pub fn cancel_move(
        &mut self,
        agent_id: &str,
        session: &acp::SessionId,
        cx: &mut Context<Self>,
    ) {
        self.moving.remove(&chat_id(agent_id, &session.0));
        cx.notify();
    }

    /// The PC that a chat is going to when it is done.
    pub fn moving_to(&self, agent_id: &str, session: &acp::SessionId) -> Option<PcKind> {
        self.moving.get(&chat_id(agent_id, &session.0)).copied()
    }
}

struct Moving {
    view: Entity<ConversationView>,
    window: AnyWindowHandle,
    agent_id: AgentId,
    chat: String,
    is_empty: bool,
    place: PcKind,
    this_pc: PcKind,
}

impl Moving {
    async fn run(self, sync: &Entity<PcSync>, files: Files, cx: &mut AsyncApp) -> Result<Moved> {
        let link = sync.read_with(cx, |sync, _| sync.link.clone());
        if !self.is_empty {
            wait_until_ready(sync, &self.chat, cx).await?;
        }
        let project = self.project(sync, cx).await?;
        let from_here = self.place != self.this_pc;
        let repositories = match (files, from_here) {
            (Files::Push, true) => push(sync, project.clone(), cx).await?,
            (Files::Push, false) => {
                let project = project.clone();
                ask(&link, Ask::Push { project }, cx).await?
            }
            (_, true) => look_at_git(sync, project.clone(), cx).await?,
            (_, false) => {
                let project = project.clone();
                ask(&link, Ask::LookAtGit { project }, cx).await?
            }
        };
        if files == Files::Ask && !repositories.iter().all(Repository::is_in_git) {
            return Ok(Moved::NotInGit(
                repositories
                    .into_iter()
                    .filter(|repository| !repository.is_in_git())
                    .collect(),
            ));
        }
        let pulled = if files == Files::Leave || repositories.is_empty() {
            None
        } else if from_here {
            let question = Ask::Pull {
                project: project.clone(),
                repositories: repositories.clone(),
            };
            Some(ask::<()>(&link, question, cx).await)
        } else {
            Some(pull(sync, project.clone(), repositories.clone(), cx).await)
        };
        match (self.is_empty, from_here) {
            (true, true) => self.start_there(sync, project, cx).await?,
            // A chat without messages starts again, because there is nothing to move.
            (true, false) => self.window.update(cx, |_, window, cx| {
                self.view
                    .update(cx, |view, cx| view.switch_session(None, window, cx))
            })?,
            (false, _) => move_when_ready(sync, &self.chat, self.place, cx).await?,
        }
        self.tell(pulled, &repositories, cx);
        Ok(Moved::Done)
    }

    async fn project(
        &self,
        sync: &Entity<PcSync>,
        cx: &mut AsyncApp,
    ) -> Result<Vec<ProjectFolder>> {
        let (paths, folders, this_pc) = cx.update(|cx| {
            let thread = self.view.read(cx).root_thread(cx);
            let thread = thread.context("this chat is not open")?.read(cx);
            let project = thread.project().read(cx).project_group_key(cx);
            let sync = sync.read(cx);
            anyhow::Ok((
                project.path_list().clone(),
                sync.folders.clone(),
                sync.this_pc.clone(),
            ))
        })?;
        anyhow::ensure!(!paths.is_empty(), "this chat has no project");
        Ok(cx
            .background_spawn(async move {
                paths
                    .ordered_paths()
                    .map(|path| folders.describe(path, &this_pc))
                    .collect()
            })
            .await)
    }

    async fn start_there(
        &self,
        sync: &Entity<PcSync>,
        project: Vec<ProjectFolder>,
        cx: &mut AsyncApp,
    ) -> Result<()> {
        let link = sync.read_with(cx, |sync, _| sync.link.clone());
        let question = Ask::New {
            agent_id: self.agent_id.to_string(),
            project,
        };
        let session: String = ask(&link, question, cx).await?;
        sync.update(cx, |sync, _| {
            sync.new_chats
                .insert(chat_id(self.agent_id.as_ref(), &session), self.place);
        });
        self.window.update(cx, |_, window, cx| {
            self.view.update(cx, |view, cx| {
                view.switch_session(Some(acp::SessionId::new(session)), window, cx)
            })
        })
    }

    /// Says in the chat what happened to the files.
    fn tell(&self, pulled: Option<Result<()>>, repositories: &[Repository], cx: &mut AsyncApp) {
        let from = other_pc(self.place).lowercase();
        let (severity, text) = match pulled {
            None => return,
            Some(Ok(())) => {
                let branch = match repositories {
                    [only] => format!(", branch {}", only.branch),
                    _ => String::new(),
                };
                (
                    acp::NoticeSeverity::Info,
                    format!("Moved from the {from}. Files pulled from Git{branch}."),
                )
            }
            Some(Err(error)) => (
                acp::NoticeSeverity::Warning,
                format!("Moved from the {from}, but without its newest files: {error:#}."),
            ),
        };
        let view = self.view.clone();
        cx.spawn(async move |cx| {
            // The chat opens again after a move.
            cx.background_executor()
                .timer(Duration::from_millis(500))
                .await;
            let thread = opened(&view, cx).await?;
            thread.update(cx, |thread, cx| {
                thread.push_notice(acp::Notice::new(severity, text), cx)
            });
            anyhow::Ok(())
        })
        .detach();
    }
}

async fn wait_until_ready(sync: &Entity<PcSync>, chat: &str, cx: &mut AsyncApp) -> Result<()> {
    loop {
        let is_busy = sync.update(cx, |sync, cx| {
            anyhow::ensure!(sync.moving.contains_key(chat), "the move was cancelled");
            Ok(metadata_of(chat, cx).is_some_and(|chat| sync.is_busy(&chat, cx)))
        })?;
        if !is_busy {
            return Ok(());
        }
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
    }
}

async fn move_when_ready(
    sync: &Entity<PcSync>,
    chat: &str,
    place: PcKind,
    cx: &mut AsyncApp,
) -> Result<()> {
    let mut idle_since = None;
    loop {
        let (is_busy, link) = sync.update(cx, |sync, cx| {
            anyhow::ensure!(sync.moving.contains_key(chat), "the move was cancelled");
            anyhow::ensure!(sync.is_connected(cx), "the other PC is not connected");
            let is_busy = metadata_of(chat, cx).is_some_and(|chat| sync.is_busy(&chat, cx));
            Ok((is_busy, sync.link.clone()))
        })?;
        if is_busy {
            idle_since = None;
        } else {
            let now = cx.background_executor().now();
            let since = *idle_since.get_or_insert(now);
            anyhow::ensure!(
                now.saturating_duration_since(since) < MAX_OPENING_TIME,
                "the last messages did not get to the other PC"
            );
            if is_settled(sync, chat, cx).await {
                let question = Ask::Place {
                    chat: chat.to_string(),
                    place,
                };
                if ask::<bool>(&link, question, cx).await? {
                    sync.update(cx, |sync, cx| sync.place_changed(chat, place, cx));
                    return Ok(());
                }
            }
        }
        cx.background_executor()
            .timer(Duration::from_millis(500))
            .await;
    }
}

/// Whether both PCs have everything of a chat, as far as this one knows.
async fn is_settled(sync: &Entity<PcSync>, chat: &str, cx: &mut AsyncApp) -> bool {
    let reading = cx.update(|cx| {
        let metadata = metadata_of(chat, cx)?;
        if sync.read(cx).is_busy(&metadata, cx) {
            return None;
        }
        Some(read_chat(sync, metadata, false, cx))
    });
    let Some(reading) = reading else {
        return false;
    };
    let hash = match reading.await {
        Ok(chat) => cx.background_spawn(async move { chat.hash() }).await,
        Err(error) => {
            log::debug!("my pcs: {chat} can not move yet: {error:#}");
            return false;
        }
    };
    sync.update(cx, |sync, cx| {
        let agreed = sync.rows.get(chat).and_then(|row| row.agreed.as_ref());
        let is_settled = agreed == Some(&hash);
        if !is_settled {
            sync.look_again_in(Duration::from_millis(200), cx);
        }
        is_settled
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_files_in_a_message_get_the_path_of_the_other_pc() {
        let folders = |path: &str| {
            KnownFolders::new([("git:a.example/x/app".to_string(), PathBuf::from(path))])
        };
        let message = serde_json::json!([
            {"text": "Look at C:\\Code\\My App\\a.rs, not at C:\\Code\\My App-2"},
            {"uri": "file:///C:/Code/My%20App/a.rs"},
        ]);
        let shared = with_shared_paths(message, &folders("C:\\Code\\My App"));
        let there = with_local_paths(shared, &folders("D:\\Repos\\app"));
        assert_eq!(
            there,
            serde_json::json!([
                {"text": "Look at D:/Repos/app\\a.rs, not at C:\\Code\\My App-2"},
                {"uri": "file:///D:/Repos/app/a.rs"},
            ])
        );
    }
}
