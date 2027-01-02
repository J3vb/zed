//! Runs a task: its own copy of the project, and a chat that is followed until
//! the task needs the person or is done.

use std::{
    path::{Path, PathBuf},
    time::Duration,
};

use agent::ZED_AGENT_ID;
use agent_client_protocol::v2::schema as acp;
use agent_settings::{AgentProfileId, AgentSettings};
use agent_ui::thread_metadata_store::ThreadMetadataStore;
use anyhow::{Context as _, Result, bail, ensure};
use collections::HashSet;
use futures::{FutureExt as _, select_biased};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Subscription, Task, WeakEntity};
use orchestrator::{
    Chat, Check, Claim, Problem, TaskId, Tokens, Worktree,
    worktree::{self, ChangedFile},
};
use project::{
    AgentId,
    trusted_worktrees::{PathTrust, TrustedWorktrees},
};
use settings::Settings as _;
use task_chats::{ChatState, NewTaskChat, TaskChat};
use util::{ResultExt as _, path_list::PathList};
use workspace::{MultiWorkspace, RemovalIntent};

use crate::{
    chat, command,
    manager::{Orchestrator, now},
    words::RUNNING_CHECK,
};

const PROFILE: &str = "write";
const SHOWN_LINES: usize = 6;
const LOOK_AT_STOP: Duration = Duration::from_millis(300);

pub(crate) struct RunningTask {
    pub chat: Entity<TaskChat>,
    run: u32,
    folder: PathBuf,
    /// What was already written down as usage.
    counted: Tokens,
    /// Zed looks at the files of a task that is ready, and runs the check.
    pub finishing: Option<Task<()>>,
    _subscriptions: [Subscription; 2],
}

/// The agent that the person has to sign in to.
#[derive(Debug)]
pub(crate) struct SignInFirst(pub String);

impl std::fmt::Display for SignInFirst {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{} is not signed in", self.0)
    }
}

impl std::error::Error for SignInFirst {}

fn about_signing_in(text: &str) -> bool {
    let text = text.to_lowercase();
    ["sign in", "authenticat", "log in", "logged in"]
        .iter()
        .any(|words| text.contains(words))
}

fn with_sign_in(error: anyhow::Error, agent: &str) -> anyhow::Error {
    if agent != ZED_AGENT_ID.as_ref() && about_signing_in(&format!("{error:#}")) {
        SignInFirst(agent.to_string()).into()
    } else {
        error
    }
}

pub(crate) async fn start(
    this: &WeakEntity<Orchestrator>,
    claim: Claim,
    folder: PathBuf,
    cx: &mut AsyncApp,
) -> Result<()> {
    let Claim {
        task,
        model,
        message,
    } = claim;
    let (id, run) = (task.id, task.run);
    let project = this.read_with(cx, |this, _| this.project_folder(&task.project))??;
    let worktree = match task.worktree.clone() {
        Some(worktree) => worktree,
        None => {
            let worktree = cx
                .background_spawn({
                    let project = project.clone();
                    async move { worktree::create(&project, &folder, id).await }
                })
                .await?;
            this.update(cx, |this, _| {
                this.queue.made_worktree(id, worktree.clone(), now())
            })??;
            worktree
        }
    };
    if task.update_first {
        cx.background_spawn({
            let (worktree, title) = (worktree.clone(), task.title.clone());
            async move { worktree::bring_in_target(&worktree, &title).await }
        })
        .await?;
        this.update(cx, |this, _| this.queue.updated_worktree(id, now()))??;
    }
    let path = PathBuf::from(&worktree.path);
    trust(&project, &path, cx).await?;
    ensure_wanted(this, id, run, cx)?;
    // Another step of `start` can not know that the first command did not run yet.
    let needs_setup =
        this.read_with(cx, |this, _| anyhow::Ok(this.queue.task(id)?.needs_setup))??;
    let message = if needs_setup {
        set_up(this, id, run, &project, &worktree, message.clone(), cx).await?
    } else {
        message
    };
    if task.may.is_some() {
        let agent = AgentId::new(model.agent.clone());
        cx.update(|cx| task_chats::limit_agent(&agent, &path, task.may, cx));
    }

    let known = task.chat.clone().filter(|chat| chat.agent == model.agent);
    let chat = match known {
        Some(known) => {
            let chat = attach(&known, cx)
                .await
                .map_err(|error| with_sign_in(error, &model.agent))?;
            ensure_wanted(this, id, run, cx)?;
            if let Some(may) = task.may {
                task_chats::limit(&chat, may, path.clone(), cx).await?;
            }
            if let Some(model) = &model.model {
                set_model(&chat, model, cx)?;
            }
            this.update(cx, |this, cx| {
                this.follow(id, run, path.clone(), chat.clone(), cx)
            })?;
            chat.update(cx, |chat, cx| chat.send(vec![message.into()], cx));
            chat
        }
        None => {
            let context = task.context.clone().map(task_chats::context_block);
            // Another agent does not know what was said before.
            let message = match (&task.chat, message.starts_with(&task.prompt)) {
                (Some(_), false) => format!(
                    "{}\n\nAnother agent already worked on this, and its files are here. \
                     Look at them first.\n\n{message}",
                    task.prompt
                ),
                _ => message,
            };
            let profile = cx.update(|cx| {
                (model.agent == ZED_AGENT_ID.as_ref()
                    && AgentSettings::get_global(cx)
                        .profiles
                        .contains_key(&AgentProfileId(PROFILE.into())))
                .then(|| PROFILE.to_string())
            });
            let chat = task_chats::start(
                NewTaskChat {
                    folders: PathList::new(std::slice::from_ref(&path)),
                    agent: AgentId::new(model.agent.clone()),
                    model: model.model.clone(),
                    profile,
                    may: task.may,
                    title: task.title.clone().into(),
                    prompt: match context {
                        // The label of the context comes right after the text.
                        Some(context) => vec![format!("{message} ").into(), context],
                        None => vec![message.into()],
                    },
                },
                cx,
            )
            .await
            .map_err(|error| with_sign_in(error, &model.agent))?;
            this.update(cx, |this, cx| {
                this.follow(id, run, path.clone(), chat.clone(), cx)
            })?;
            chat
        }
    };
    let session = cx.update(|cx| chat.read(cx).session_id(cx).0.to_string());
    let is_wanted = this.update(cx, |this, cx| {
        this.queue.has_chat(
            id,
            Chat {
                agent: model.agent.clone(),
                session,
            },
            now(),
        )?;
        this.queue.message_sent(id, run, now())?;
        let is_wanted = this.is_wanted(id, run);
        if is_wanted {
            this.look_at(id, cx);
        } else {
            this.running.remove(&id);
        }
        this.changed(cx);
        anyhow::Ok(is_wanted)
    })??;
    if !is_wanted {
        // Stopped while the agent was starting.
        chat.update(cx, |chat, cx| chat.stop(cx)).await?;
    }
    Ok(())
}

/// Copies the files and runs the first command of the project. Returns what the agent
/// gets as its message.
async fn set_up(
    this: &WeakEntity<Orchestrator>,
    id: TaskId,
    run: u32,
    project: &Path,
    worktree: &Worktree,
    message: String,
    cx: &mut AsyncApp,
) -> Result<String> {
    let setup = this.read_with(cx, |this, _| {
        anyhow::Ok(this.task_setup(&this.queue.task(id)?.project))
    })??;
    let has_work = cx
        .background_spawn({
            let (project, worktree) = (project.to_path_buf(), worktree.clone());
            let copy = setup.copy.clone();
            async move {
                worktree::copy_files(&project, &worktree, &copy).await?;
                worktree::has_commits(&worktree).await
            }
        })
        .await?;
    let command = setup.run_first;
    let message = if command.is_empty() {
        message
    } else if has_work {
        // An agent can have changed what the command does, so an agent runs it, with
        // the limits that agents have.
        format!(
            "{message}\n\nThis copy of the project is new on this PC. Run this first to \
             prepare it: {command}"
        )
    } else {
        this.update(cx, |this, cx| {
            this.queue
                .is_doing(id, run, Some(format!("running {command}")), None, now())?;
            this.changed(cx);
            anyhow::Ok(())
        })??;
        let path = PathBuf::from(&worktree.path);
        let (panel, _) = task_chats::panel_for(PathList::new(&[&path]), cx).await?;
        let project = panel.read_with(cx, |panel, _| panel.project().clone());
        let shell = util::get_default_system_shell_preferring_bash();
        let mut own_cx = cx.clone();
        let running = command::run(project, path, command.clone(), shell, None, &mut own_cx);
        let mut running = Box::pin(running.fuse());
        let ran = loop {
            let mut timer = cx.background_executor().timer(LOOK_AT_STOP).fuse();
            select_biased! {
                ran = running => break ran?,
                _ = timer => ensure_wanted(this, id, run, cx)?,
            }
        };
        if !ran.passed {
            // The person reads this in a small bar, and the reason is mostly at the end.
            let lines: Vec<_> = ran.output.lines().collect();
            let end = lines[lines.len().saturating_sub(SHOWN_LINES)..].join("\n");
            bail!("The first command in Task setup failed: {command}\n{end}");
        }
        message
    };
    this.update(cx, |this, cx| {
        this.queue.set_up(id, setup.copy, now())?;
        if this.is_wanted(id, run) {
            this.queue.is_doing(id, run, None, None, now())?;
        }
        this.changed(cx);
        anyhow::Ok(message)
    })?
}

fn ensure_wanted(
    this: &WeakEntity<Orchestrator>,
    id: TaskId,
    run: u32,
    cx: &mut AsyncApp,
) -> Result<()> {
    let is_wanted = this.read_with(cx, |this, _| this.is_wanted(id, run))?;
    ensure!(is_wanted, "this task was stopped before it started");
    Ok(())
}

async fn attach(chat: &Chat, cx: &mut AsyncApp) -> Result<Entity<TaskChat>> {
    task_chats::attach(
        AgentId::new(chat.agent.clone()),
        acp::SessionId::new(chat.session.clone()),
        cx,
    )
    .await
}

/// Only does something for the Zed Agent, because others have one own model here.
fn set_model(chat: &Entity<TaskChat>, model: &str, cx: &mut AsyncApp) -> Result<()> {
    let model: language_model::SelectedModel = model
        .parse()
        .map_err(|error: String| anyhow::anyhow!(error))?;
    cx.update(|cx| {
        let native = chat.read(cx).view().read(cx).as_native_thread(cx);
        let Some(native) = native else {
            return Ok(());
        };
        let found = language_model::LanguageModelRegistry::global(cx)
            .update(cx, |registry, cx| registry.select_model(&model, cx))
            .with_context(|| format!("the model {} is not available", model.model.0))?;
        native.update(cx, |native, cx| {
            if native.model().map(|model| model.id()) != Some(found.id()) {
                native.set_model(found, cx);
            }
        });
        Ok(())
    })
}

/// The own copy of a project is as safe as the project itself.
async fn trust(project: &Path, worktree: &Path, cx: &mut AsyncApp) -> Result<()> {
    if cx
        .update(|cx| TrustedWorktrees::try_get_global(cx))
        .is_none()
    {
        return Ok(());
    }
    let (panel, _) = task_chats::panel_for(PathList::new(&[project]), cx).await?;
    let is_restricted = cx.update(|cx| {
        let store = panel.read(cx).project().read(cx).worktree_store();
        TrustedWorktrees::has_restricted_worktrees(&store, cx)
    });
    ensure!(
        !is_restricted,
        "this project is not trusted yet. Open it and choose to trust it first"
    );
    let (panel, _) = task_chats::panel_for(PathList::new(&[worktree]), cx).await?;
    cx.update(|cx| {
        let store = panel.read(cx).project().read(cx).worktree_store();
        if let Some(trusted) = TrustedWorktrees::try_get_global(cx) {
            trusted.update(cx, |trusted, cx| {
                let paths = HashSet::from_iter([PathTrust::AbsPath(worktree.to_path_buf())]);
                trusted.trust(&store, paths, cx);
            });
        }
    });
    Ok(())
}

impl Orchestrator {
    fn is_wanted(&self, id: TaskId, run: u32) -> bool {
        self.queue
            .task(id)
            .is_ok_and(|task| task.run == run && task.is_working())
    }

    fn follow(
        &mut self,
        id: TaskId,
        run: u32,
        folder: PathBuf,
        chat: Entity<TaskChat>,
        cx: &mut Context<Self>,
    ) {
        let thread = chat.read(cx).thread().clone();
        let subscriptions = [
            cx.observe(&chat, move |this, _, cx| this.look_at(id, cx)),
            cx.observe(&thread, move |this, _, cx| this.look_at(id, cx)),
        ];
        let counted = match self.running.remove(&id) {
            Some(before) if before.chat.read(cx).thread() == &thread => before.counted,
            // What the chat used before is already in the numbers.
            _ if thread.read(cx).entries().is_empty() => Tokens::default(),
            _ => tokens(&chat, cx),
        };
        self.running.insert(
            id,
            RunningTask {
                chat,
                run,
                folder,
                counted,
                finishing: None,
                _subscriptions: subscriptions,
            },
        );
    }

    /// Writes down what changed in the chat of a task.
    fn look_at(&mut self, id: TaskId, cx: &mut Context<Self>) {
        let Some(running) = self.running.get(&id) else {
            return;
        };
        let chat = running.chat.clone();
        let mut run = running.run;
        let state = chat.read(cx).state().clone();
        let thread = chat.read(cx).thread().clone();
        let Ok(task) = self.queue.task(id) else {
            return;
        };
        // The chat is only known to belong to the task once it is written down.
        if task.chat.is_none() {
            return;
        }
        let before = task.state.clone();
        if state == ChatState::Working && !is_going(task) {
            // The person wrote a message in the chat itself.
            match self.queue.went_on(id, now()) {
                Ok(new_run) => {
                    run = new_run;
                    if let Some(running) = self.running.get_mut(&id) {
                        running.run = run;
                        running.finishing = None;
                    }
                }
                Err(error) => {
                    log::error!("orchestrator: {error:#}");
                    return;
                }
            }
        }
        if state == ChatState::Working
            && let Some(running) = self.running.get_mut(&id)
            && running.finishing.take().is_some()
        {
            // The person already wrote the next message.
            self.queue.forget_check(id, now()).log_err();
        }
        if !state.is_active() {
            self.count(id, cx);
            // Nothing of a task runs on after it, or while its check runs.
            thread.update(cx, |thread, cx| thread.stop_background_terminals(cx));
        }
        let result = match state {
            ChatState::Working => {
                let (doing, command) = chat::doing(thread.read(cx), cx);
                self.queue.is_doing(id, run, doing, command, now())
            }
            ChatState::NeedsPermission | ChatState::AsksQuestion => {
                self.ask_person(id, run, &thread, cx)
            }
            ChatState::Finished => {
                self.finish(id, run, &thread, cx);
                Ok(())
            }
            ChatState::Stopped if self.is_wanted(id, run) => {
                let by = self.this_pc(cx).lowercase().to_string();
                let stopped = self.queue.stopped(id, by, Vec::new(), now());
                self.read_files(id, cx);
                stopped
            }
            ChatState::Failed(reason) => {
                let agent = chat.read(cx).agent().to_string();
                let problem = if agent != ZED_AGENT_ID.as_ref() && about_signing_in(&reason) {
                    Problem::SignIn(agent)
                } else {
                    Problem::Failed(reason.to_string())
                };
                self.queue.needs(id, run, problem, now())
            }
            ChatState::Stopped | ChatState::Idle => Ok(()),
        };
        result.log_err();
        if self.queue.task(id).is_ok_and(|task| task.state != before) {
            self.changed(cx);
        }
    }

    fn ask_person(
        &mut self,
        id: TaskId,
        run: u32,
        thread: &Entity<acp_thread::AcpThread>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let Some(folder) = self.running.get(&id).map(|running| running.folder.clone()) else {
            return Ok(());
        };
        // The choices for work that nobody watches come before the settings, and
        // `task_chats` already gave the answer that they allow.
        let settings = self
            .queue
            .task(id)
            .is_ok_and(|task| task.may.is_none())
            .then(|| self.queue.settings().clone());
        // The chat can not change while it tells that it changed.
        cx.spawn({
            let thread = thread.clone();
            async move |this, cx| {
                if let Some(settings) = settings {
                    cx.update(|cx| chat::answer_from_settings(&thread, &settings, &folder, cx));
                }
                this.update(cx, |this, cx| {
                    let Some(problem) = chat::problem(thread.read(cx), cx) else {
                        return;
                    };
                    this.queue.needs(id, run, problem, now()).log_err();
                    this.changed(cx);
                })
                .ok();
            }
        })
        .detach();
        Ok(())
    }

    fn finish(
        &mut self,
        id: TaskId,
        run: u32,
        thread: &Entity<acp_thread::AcpThread>,
        cx: &mut Context<Self>,
    ) {
        let worktree = self
            .queue
            .task(id)
            .ok()
            .filter(|task| task.run == run && is_going(task))
            .and_then(|task| task.worktree.clone());
        let Some(running) = self.running.get_mut(&id) else {
            return;
        };
        let Some(worktree) = worktree.filter(|_| running.finishing.is_none()) else {
            return;
        };
        let summary = chat::summary(thread.read(cx), cx);
        let tests = chat::test_run(thread.read(cx), cx);
        running.finishing = Some(cx.spawn(async move |this, cx| {
            let result = look_at_work(&this, id, run, &worktree, cx).await;
            this.update(cx, |this, cx| {
                let running = this.running.get_mut(&id);
                let chat = running.map(|running| {
                    running.finishing = None;
                    running.chat.clone()
                });
                let result = match result {
                    Ok((files, Some(check))) if !check.passed && check.tried < check.tries => {
                        let check = Check {
                            tried: check.tried + 1,
                            ..check
                        };
                        this.let_agent_fix(id, run, files, check, chat, cx)
                    }
                    Ok((files, check)) => {
                        this.queue
                            .finished(id, run, files, summary, tests, check, now())
                    }
                    Err(error) => {
                        let problem = Problem::Failed(format!("{error:#}"));
                        this.queue.needs(id, run, problem, now())
                    }
                };
                result.log_err();
                this.changed(cx);
            })
            .ok();
        }));
    }

    fn let_agent_fix(
        &mut self,
        id: TaskId,
        run: u32,
        files: Vec<ChangedFile>,
        check: Check,
        chat: Option<Entity<TaskChat>>,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let chat = chat.context("the chat of this task is closed")?;
        let message = check.message();
        self.queue.set_files(id, files)?;
        self.queue.fixes_check(id, run, check, now())?;
        self.queue.is_doing(id, run, None, None, now())?;
        chat.update(cx, |chat, cx| chat.send(vec![message.into()], cx));
        self.queue.message_sent(id, run, now())
    }

    fn read_files(&mut self, id: TaskId, cx: &mut Context<Self>) {
        let worktree = self
            .queue
            .task(id)
            .ok()
            .and_then(|task| task.worktree.clone());
        let Some(worktree) = worktree else {
            return;
        };
        cx.spawn(async move |this, cx| {
            let files = cx
                .background_spawn(async move { worktree::changed_files(&worktree).await })
                .await
                .log_err()
                .unwrap_or_default();
            this.update(cx, |this, cx| {
                this.queue.set_files(id, files).log_err();
                this.changed(cx);
            })
            .ok();
        })
        .detach();
    }

    /// Adds what the chat used since the last time to the numbers of its model.
    pub(crate) fn count(&mut self, id: TaskId, cx: &App) {
        let model = self.queue.task(id).ok().and_then(|task| task.model.clone());
        let (Some(running), Some(model)) = (self.running.get_mut(&id), model) else {
            return;
        };
        let total = tokens(&running.chat, cx);
        let new = total.since(&running.counted);
        running.counted = total;
        self.queue.add_usage(&model, new, now()).log_err();
    }
}

/// Also while it waits for an answer.
fn is_going(task: &orchestrator::Task) -> bool {
    use orchestrator::State;
    matches!(
        task.state,
        State::Working { .. } | State::NeedsInput(Problem::Permission(_) | Problem::Question(_))
    )
}

fn tokens(chat: &Entity<TaskChat>, cx: &App) -> Tokens {
    let chat = chat.read(cx);
    match chat.view().read(cx).as_native_thread(cx) {
        Some(native) => {
            let usage = native.read(cx).cumulative_token_usage();
            Tokens {
                input: usage.input_tokens,
                output: usage.output_tokens,
                cache_read: usage.cache_read_input_tokens,
                cache_write: usage.cache_creation_input_tokens,
            }
        }
        // Other agents only tell the total.
        None => Tokens {
            input: chat
                .thread()
                .read(cx)
                .cumulative_tokens()
                .unwrap_or_default(),
            ..Tokens::default()
        },
    }
}

/// What a task changed, and whether that passes the check of the project.
async fn look_at_work(
    this: &WeakEntity<Orchestrator>,
    id: TaskId,
    run: u32,
    worktree: &Worktree,
    cx: &mut AsyncApp,
) -> Result<(Vec<ChangedFile>, Option<Check>)> {
    let files = cx
        .background_spawn({
            let worktree = worktree.clone();
            async move { worktree::changed_files(&worktree).await }
        })
        .await?;
    let (setup, tried, chat, may) = this.read_with(cx, |this, _| {
        let task = this.queue.task(id)?;
        let tried = task.check.as_ref().map_or(0, |check| check.tried);
        let chat = this.running.get(&id).map(|running| running.chat.clone());
        anyhow::Ok((this.task_setup(&task.project), tried, chat, task.may))
    })??;
    let Some(chat) = chat.filter(|_| !files.is_empty() && !setup.check.is_empty()) else {
        return Ok((files, None));
    };
    this.update(cx, |this, cx| {
        this.queue
            .is_doing(id, run, Some(RUNNING_CHECK.into()), None, now())?;
        this.changed(cx);
        anyhow::Ok(())
    })??;
    let (project, limits) = cx.update(|cx| {
        let chat = chat.read(cx);
        let project = chat.thread().read(cx).project().clone();
        let native = chat.view().read(cx).as_native_thread(cx);
        let native = native.as_ref().map(|native| native.read(cx));
        let unattended = may.map(|may| (may, PathBuf::from(&worktree.path)));
        let limits = agent::command_limits(project.read(cx), native, unattended, cx);
        (project, limits)
    });
    let ran = match limits {
        Ok(limits) => {
            command::run(
                project,
                PathBuf::from(&worktree.path),
                setup.check.clone(),
                limits.shell,
                limits.sandbox,
                cx,
            )
            .await
        }
        Err(error) => Err(error),
    };
    let check = match ran {
        Ok(ran) => Check {
            command: setup.check,
            passed: ran.passed,
            seconds: ran.seconds,
            tried,
            tries: setup.tries,
            output: if ran.passed {
                String::new()
            } else {
                ran.output
            },
        },
        // No agent can fix that the check does not start.
        Err(error) => Check {
            command: setup.check,
            passed: false,
            seconds: 0,
            tried: 0,
            tries: 0,
            output: format!("Zed could not run this check. {error:#}"),
        },
    };
    // The check can make files too.
    let files = cx
        .background_spawn({
            let worktree = worktree.clone();
            async move { worktree::changed_files(&worktree).await }
        })
        .await?;
    Ok((files, Some(check)))
}

/// Moves the chat of a task to the project itself, and closes the copy.
pub(crate) async fn leave_worktree(
    chat: Option<Chat>,
    worktree: &Path,
    project: &Path,
    cx: &mut AsyncApp,
) -> Result<()> {
    if let Some(chat) = chat {
        cx.update(|cx| {
            let Some(store) = ThreadMetadataStore::try_global(cx) else {
                return;
            };
            store.update(cx, |store, cx| {
                let session = acp::SessionId::new(chat.session);
                if let Some(thread) = store
                    .entry_by_session(&session)
                    .map(|entry| entry.thread_id)
                {
                    store.unarchive(thread, cx);
                    store.update_working_directories(thread, PathList::new(&[project]), cx);
                }
            });
        });
    }
    let paths = PathList::new(&[worktree]);
    let windows: Vec<_> = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .collect()
    });
    for window in windows {
        let closing = window.update(cx, |multi_workspace, window, cx| {
            let workspace = multi_workspace.workspace_for_paths(&paths, None, cx)?;
            Some(multi_workspace.remove([workspace], RemovalIntent::KeepProject, window, cx))
        });
        if let Some(Some(closing)) = closing.log_err() {
            closing.await?;
        }
    }
    Ok(())
}
