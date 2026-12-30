//! Tasks that were started by voice. Each one is a normal thread that works in
//! the background, and this follows how far it is.

use std::time::Duration;

use acp_thread::AcpThreadEvent;
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::{Context as _, Result};
use gpui::{
    App, AppContext as _, AsyncWindowContext, Context, Entity, EventEmitter, Global, SharedString,
    Subscription, Task, WeakEntity, Window,
};
use ui::{ActiveTheme as _, Color};
use util::ResultExt as _;
use workspace::{MultiWorkspace, OpenMode, PathList, ProjectGroupKey, Workspace};

use crate::{
    AgentInitialContent, AgentPanel, AgentThreadSource, ConversationView, CreateThreadOptions,
    StateChange, ThreadId, ThreadTarget, agent_panel::AgentPanelEvent,
    conversation_view::ThreadProgress,
};

const TITLE_LENGTH: usize = 60;

#[derive(Clone)]
pub(crate) struct TaskProject {
    pub name: SharedString,
    pub key: ProjectGroupKey,
    pub paths: PathList,
    /// Set for the project of the chat itself.
    pub workspace: Option<WeakEntity<Workspace>>,
}

#[derive(Clone)]
pub(crate) struct TaskPlan {
    pub prompt: String,
    pub project: TaskProject,
    pub target: ThreadTarget,
}

impl TaskPlan {
    pub fn title(&self) -> SharedString {
        task_title(&self.prompt)
    }
}

/// The task in a few words, for in the strip and the thread list.
pub(crate) fn task_title(prompt: &str) -> SharedString {
    util::truncate_and_trailoff(prompt.trim_end_matches('.'), TITLE_LENGTH).into()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VoiceTaskState {
    Starting,
    Working,
    NeedsInput(SharedString),
    ReadyForReview { changed_files: usize },
    SignIn,
    Failed(SharedString),
}

pub(crate) struct VoiceTask {
    pub id: usize,
    pub plan: TaskPlan,
    pub state: VoiceTaskState,
    thread: Option<TaskThread>,
    /// A message for a chosen model waits until the thread uses that model.
    unsent_model: Option<String>,
    subscriptions: Vec<Subscription>,
    follows_thread: bool,
    _start: Task<()>,
}

struct TaskThread {
    id: ThreadId,
    workspace: WeakEntity<Workspace>,
    panel: WeakEntity<AgentPanel>,
    view: WeakEntity<ConversationView>,
}

/// The state of this task changed.
pub(crate) struct VoiceTaskChanged(pub usize);

#[derive(Default)]
pub struct VoiceTasks {
    tasks: Vec<VoiceTask>,
    next_id: usize,
}

struct GlobalVoiceTasks(Entity<VoiceTasks>);

impl Global for GlobalVoiceTasks {}

impl EventEmitter<VoiceTaskChanged> for VoiceTasks {}

/// The state of a task that was started by voice, for in the list of threads.
pub fn voice_task_line(thread_id: ThreadId, cx: &App) -> Option<(SharedString, Color)> {
    let tasks = cx.try_global::<GlobalVoiceTasks>()?.0.read(cx);
    let task = tasks
        .tasks
        .iter()
        .find(|task| task.thread.as_ref().is_some_and(|it| it.id == thread_id))?;
    let (label, color) = match &task.state {
        VoiceTaskState::Starting | VoiceTaskState::Working => (
            "Working",
            Color::Custom(cx.theme().colors().terminal_ansi_cyan),
        ),
        VoiceTaskState::NeedsInput(_) | VoiceTaskState::SignIn => {
            ("Needs your input", Color::Warning)
        }
        VoiceTaskState::ReadyForReview { .. } => ("Ready for review", Color::Accent),
        VoiceTaskState::Failed(_) => ("Stopped", Color::Error),
    };
    Some((label.into(), color))
}

impl VoiceTasks {
    pub fn global(cx: &mut App) -> Entity<Self> {
        if let Some(tasks) = cx.try_global::<GlobalVoiceTasks>() {
            return tasks.0.clone();
        }
        let tasks = cx.new(|_| Self::default());
        cx.set_global(GlobalVoiceTasks(tasks.clone()));
        tasks
    }

    pub(crate) fn task(&self, id: usize) -> Option<&VoiceTask> {
        self.tasks.iter().find(|task| task.id == id)
    }

    fn task_mut(&mut self, id: usize) -> Option<&mut VoiceTask> {
        self.tasks.iter_mut().find(|task| task.id == id)
    }

    /// Starts a thread for this task without showing it.
    pub(crate) fn start(
        &mut self,
        plan: TaskPlan,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> usize {
        let id = self.next_id;
        self.next_id += 1;
        let workspace = open_in_background(&plan.project, window, cx);
        let start = cx.spawn_in(window, async move |this, cx| {
            let started = async {
                let workspace = workspace.await?;
                let panel = agent_panel(&workspace, cx).await?;
                this.update_in(cx, |this, window, cx| {
                    this.create_thread(id, workspace, panel, window, cx)
                })
            }
            .await;
            if let Err(error) = started {
                log::error!("voice task: {error:#}");
                this.update(cx, |this, cx| {
                    this.set_state(id, VoiceTaskState::Failed(format!("{error:#}").into()), cx)
                })
                .log_err();
            }
        });
        self.tasks.push(VoiceTask {
            id,
            plan,
            state: VoiceTaskState::Starting,
            thread: None,
            unsent_model: None,
            subscriptions: Vec::new(),
            follows_thread: false,
            _start: start,
        });
        cx.notify();
        id
    }

    fn create_thread(
        &mut self,
        id: usize,
        workspace: Entity<Workspace>,
        panel: Entity<AgentPanel>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(task) = self.task_mut(id) else {
            return;
        };
        let target = task.plan.target.clone();
        let message = acp_v2::ContentBlock::Text(acp_v2::TextContent::new(&task.plan.prompt));
        let title = task.plan.title();
        let (thread_id, view) = panel.update(cx, |panel, cx| {
            let thread_id = panel.create_thread_with_options(
                CreateThreadOptions {
                    title: Some(title),
                    initial_content: Some(AgentInitialContent::ContentBlock {
                        blocks: vec![message],
                        // Sending before the model is set would use the default model.
                        auto_submit: target.model.is_none(),
                    }),
                    agent: Some(target.agent),
                    model: target.model.clone(),
                    work_dirs: None,
                },
                AgentThreadSource::AgentPanel,
                window,
                cx,
            );
            (
                thread_id,
                panel.conversation_view_for_id(&thread_id, cx).cloned(),
            )
        });
        let Some(view) = view else {
            self.remove(id, cx);
            return;
        };
        let subscriptions = vec![
            cx.observe_in(&view, window, move |this, _, window, cx| {
                this.refresh(id, window, cx)
            }),
            cx.subscribe_in(
                &view,
                window,
                move |this, _, _: &StateChange, window, cx| this.refresh(id, window, cx),
            ),
            cx.subscribe(&panel, move |this, panel, event, cx| {
                if matches!(event, AgentPanelEvent::ActiveViewChanged) {
                    this.forget_when_seen(id, &panel, cx);
                }
            }),
        ];
        if let Some(task) = self.task_mut(id) {
            task.unsent_model = target.model;
            task.thread = Some(TaskThread {
                id: thread_id,
                workspace: workspace.downgrade(),
                panel: panel.downgrade(),
                view: view.downgrade(),
            });
            task.subscriptions = subscriptions;
        }
        self.refresh(id, window, cx);
        cx.notify();
    }

    fn refresh(&mut self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.task_mut(id) else {
            return;
        };
        let Some(thread) = &task.thread else {
            return;
        };
        let Some(view) = thread.view.upgrade() else {
            self.remove(id, cx);
            return;
        };

        if !task.follows_thread
            && let Some(thread) = view.read(cx).root_thread(cx)
        {
            task.follows_thread = true;
            let subscription = cx.subscribe_in(
                &thread,
                window,
                move |_, _, _: &AcpThreadEvent, window, cx| {
                    // The thread is still being changed when it sends an event.
                    cx.defer_in(window, move |this, window, cx| this.refresh(id, window, cx));
                },
            );
            task.subscriptions.push(subscription);
        }

        if let Some(model) = &task.unsent_model
            && let Some(thread_view) = view.read(cx).root_thread_view()
            && let Some(native_thread) = thread_view.read(cx).as_native_thread(cx)
            && let Some(current) = native_thread.read(cx).model()
            && format!("{}/{}", current.provider_id().0, current.id().0) == *model
        {
            task.unsent_model = None;
            thread_view.update(cx, |view, cx| view.send(window, cx));
            return;
        }

        let started = task.state != VoiceTaskState::Starting;
        let state = match view.read(cx).progress(cx) {
            ThreadProgress::Loading => return,
            ThreadProgress::SignIn => VoiceTaskState::SignIn,
            ThreadProgress::Failed(error) => VoiceTaskState::Failed(error),
            ThreadProgress::NeedsInput(question) => VoiceTaskState::NeedsInput(question),
            ThreadProgress::Working => VoiceTaskState::Working,
            ThreadProgress::Idle {
                has_answer,
                changed_files,
            } => {
                if !started && !has_answer {
                    return;
                }
                VoiceTaskState::ReadyForReview { changed_files }
            }
        };
        self.set_state(id, state, cx);
    }

    fn set_state(&mut self, id: usize, state: VoiceTaskState, cx: &mut Context<Self>) {
        let Some(task) = self.task_mut(id) else {
            return;
        };
        let is_same = match (&task.state, &state) {
            // More changed files are not news.
            (VoiceTaskState::ReadyForReview { .. }, VoiceTaskState::ReadyForReview { .. }) => true,
            (old, new) => old == new,
        };
        task.state = state;
        if is_same {
            return;
        }
        let panel = task
            .thread
            .as_ref()
            .and_then(|thread| thread.panel.upgrade());
        cx.emit(VoiceTaskChanged(id));
        cx.notify();
        if let Some(panel) = panel {
            self.forget_when_seen(id, &panel, cx);
        }
    }

    /// A task that is ready stays in the list as such until its thread is opened.
    fn forget_when_seen(&mut self, id: usize, panel: &Entity<AgentPanel>, cx: &mut Context<Self>) {
        let is_seen = self.task(id).is_some_and(|task| {
            matches!(task.state, VoiceTaskState::ReadyForReview { .. })
                && task.thread.as_ref().map(|thread| thread.id)
                    == panel.read(cx).active_thread_id(cx)
        });
        if is_seen {
            self.remove(id, cx);
        }
    }

    fn remove(&mut self, id: usize, cx: &mut Context<Self>) {
        self.tasks.retain(|task| task.id != id);
        cx.emit(VoiceTaskChanged(id));
        cx.notify();
    }

    /// Takes back a task that did not start, to try it with another agent.
    pub(crate) fn take_back(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<TaskPlan> {
        let task = self.task(id)?;
        let plan = task.plan.clone();
        if let Some(thread) = &task.thread
            && let Some(panel) = thread.panel.upgrade()
        {
            let thread_id = thread.id;
            panel.update(cx, |panel, cx| {
                panel.remove_thread_without_activating_draft(thread_id, window, cx)
            });
        }
        self.remove(id, cx);
        Some(plan)
    }

    /// Shows the thread of a task. Runs after the current update, because it can
    /// replace the chat that asks for it.
    pub(crate) fn open(&self, id: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(task) = self.task(id) else {
            return;
        };
        let Some(thread) = &task.thread else {
            return;
        };
        let (Some(workspace), Some(panel)) = (thread.workspace.upgrade(), thread.panel.upgrade())
        else {
            return;
        };
        let agent = task.plan.target.agent.clone();
        let thread_id = thread.id;
        window.defer(cx, move |window, cx| {
            if let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() {
                multi_workspace.update(cx, |multi_workspace, cx| {
                    multi_workspace.activate(workspace.clone(), None, window, cx)
                });
            }
            workspace.update(cx, |workspace, cx| {
                panel.update(cx, |panel, cx| {
                    panel.load_agent_thread(
                        agent,
                        thread_id,
                        None,
                        None,
                        true,
                        AgentThreadSource::AgentPanel,
                        window,
                        cx,
                    )
                });
                workspace.focus_panel::<AgentPanel>(window, cx);
            });
        });
    }
}

fn open_in_background(
    project: &TaskProject,
    window: &mut Window,
    cx: &mut App,
) -> Task<Result<Entity<Workspace>>> {
    let current = project
        .workspace
        .as_ref()
        .and_then(|workspace| workspace.upgrade());
    if let Some(workspace) = current {
        return Task::ready(Ok(workspace));
    }
    let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() else {
        return Task::ready(Err(anyhow::anyhow!("this window has only one project")));
    };
    let project = project.clone();
    multi_workspace.update(cx, |multi_workspace, cx| {
        // Looking it up first matters: opening it again would also show it.
        let open = multi_workspace
            .last_active_workspace_for_group(&project.key, cx)
            .or_else(|| multi_workspace.workspace_for_paths(&project.paths, None, cx));
        if let Some(workspace) = open {
            return Task::ready(Ok(workspace));
        }
        multi_workspace.find_or_create_local_workspace(
            project.paths,
            Some(project.key),
            None,
            OpenMode::Add,
            None,
            window,
            cx,
        )
    })
}

/// The panels of a project load a moment after the project itself.
async fn agent_panel(
    workspace: &Entity<Workspace>,
    cx: &mut AsyncWindowContext,
) -> Result<Entity<AgentPanel>> {
    const ATTEMPTS: usize = 100;
    for _ in 0..ATTEMPTS {
        let panel = workspace.read_with(cx, |workspace, cx| workspace.panel::<AgentPanel>(cx));
        if let Some(panel) = panel {
            return Ok(panel);
        }
        cx.background_executor()
            .timer(Duration::from_millis(100))
            .await;
    }
    None.context("the project did not open")
}
