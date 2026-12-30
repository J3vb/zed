//! Starting a task by voice: Zed shows it first, and starts it after a yes.

use ui::{ContextMenu, IconPosition, PopoverMenu};
use voice_chat::{MentionedProject, Names, TaskReply, VoiceChatSettings, VoiceStatus};
use workspace::{MultiWorkspace, RecentWorkspace, WorkspaceDb};

use super::{
    strip::{main_button, message, note, row, side_button},
    *,
};
use crate::{
    ThreadTarget,
    voice_tasks::{
        TaskPlan, TaskProject, VoiceTaskChanged, VoiceTaskState, VoiceTasks, task_title,
    },
};

const STARTED_NOTICE_DURATION: Duration = Duration::from_secs(8);
/// More would not fit next to each other.
const PROJECT_BUTTONS: usize = 4;

#[derive(Default)]
pub(super) struct SpokenTasks {
    question: Option<TaskQuestion>,
    /// The task that the strip tells about.
    notice: Option<usize>,
    hide_notice: Option<Task<()>>,
    recent_projects: Vec<RecentWorkspace>,
}

struct TaskQuestion {
    prompt: String,
    target: ThreadTarget,
    /// `None` until the person chose one.
    project: Option<TaskProject>,
    was_misheard: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Asks {
    Prompt,
    Project,
    Confirmation,
}

impl TaskQuestion {
    fn asks(&self) -> Asks {
        if self.prompt.is_empty() {
            Asks::Prompt
        } else if self.project.is_none() {
            Asks::Project
        } else {
            Asks::Confirmation
        }
    }
}

struct Choices {
    targets: Vec<ThreadTarget>,
    projects: Vec<TaskProject>,
}

impl Choices {
    fn with_names<T>(&self, run: impl FnOnce(Names) -> T) -> T {
        let agents: Vec<String> = self.targets.iter().map(|it| it.name.to_string()).collect();
        let projects: Vec<String> = self.projects.iter().map(|it| it.name.to_string()).collect();
        run(Names {
            agents: &agents,
            projects: &projects,
        })
    }

    fn target(&self, index: Option<usize>) -> Option<ThreadTarget> {
        self.targets.get(index?).cloned()
    }

    fn project(&self, index: Option<usize>) -> Option<TaskProject> {
        self.projects.get(index?).cloned()
    }
}

impl ThreadView {
    pub(super) fn follow_voice_tasks(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let tasks = VoiceTasks::global(cx);
        self.voice_chat.subscriptions.push(cx.subscribe_in(
            &tasks,
            window,
            Self::handle_task_changed,
        ));

        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let fs = workspace.read(cx).app_state().fs.clone();
        let database = WorkspaceDb::global(cx);
        cx.spawn(async move |this, cx| {
            let recent_projects = database.recent_project_workspaces(fs.as_ref()).await?;
            this.update(cx, |this, _| {
                this.voice_chat.tasks.recent_projects = recent_projects;
            })
        })
        .detach_and_log_err(cx);
    }

    /// Everything a task can be started with. The project of this chat is first.
    fn task_choices(&self, window: &Window, cx: &App) -> Option<Choices> {
        let workspace = self.workspace.upgrade()?;
        let current = workspace.read(cx);
        let mut targets = ThreadTarget::agents(current, cx);
        targets.extend(ThreadTarget::local_models(cx));

        let current_key = current.project_group_key(cx);
        let mut projects = vec![TaskProject {
            name: current_key.display_name(&Default::default()),
            paths: current_key.path_list().clone(),
            key: current_key,
            workspace: Some(self.workspace.clone()),
        }];
        let open_projects = window
            .root::<MultiWorkspace>()
            .flatten()
            .map(|multi_workspace| multi_workspace.read(cx).project_group_keys())
            .unwrap_or_default()
            .into_iter()
            .map(|key| (key.path_list().clone(), key));
        let recent_projects = self
            .voice_chat
            .tasks
            .recent_projects
            .iter()
            .map(|recent| (recent.paths.clone(), recent.project_group_key()));
        for (paths, key) in open_projects.chain(recent_projects) {
            let is_known = projects
                .iter()
                .any(|project| project.key.matches_identity(&key));
            if key.host().is_none() && !is_known {
                projects.push(TaskProject {
                    name: key.display_name(&Default::default()),
                    key,
                    paths,
                    workspace: None,
                });
            }
        }
        Some(Choices { targets, projects })
    }

    fn default_task_target(&self, choices: &Choices, cx: &App) -> ThreadTarget {
        let find = |id: &str| {
            choices
                .targets
                .iter()
                .find(|target| target.model.is_none() && target.agent.id().0.as_ref() == id)
                .cloned()
        };
        let last_used = || {
            let panel = self
                .workspace
                .upgrade()?
                .read(cx)
                .panel::<crate::AgentPanel>(cx)?;
            find(panel.read(cx).selected_agent(cx).id().0.as_ref())
        };
        VoiceChatSettings::get_global(cx)
            .agent_for_tasks
            .as_deref()
            .and_then(find)
            .or_else(last_used)
            .unwrap_or_else(ThreadTarget::zed_agent)
    }

    /// Whether this was about a task, instead of a message for the agent.
    pub(super) fn hear_about_task(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(choices) = self.task_choices(window, cx) else {
            return false;
        };
        let request = choices.with_names(|names| voice_chat::parse_task_request(text, names));
        if let Some(request) = request {
            let project = match request.project {
                MentionedProject::None => choices.projects.first().cloned(),
                MentionedProject::Known(project) => choices.project(Some(project)),
                MentionedProject::Unknown => None,
            };
            let target = choices
                .target(request.agent)
                .unwrap_or_else(|| self.default_task_target(&choices, cx));
            self.voice_chat.tasks.question = Some(TaskQuestion {
                prompt: request.prompt,
                target,
                project,
                was_misheard: false,
            });
            self.ask_about_task(window, cx);
            return true;
        }

        let Some(question) = &mut self.voice_chat.tasks.question else {
            return false;
        };
        let reply = choices.with_names(|names| voice_chat::parse_task_reply(text, names));
        question.was_misheard = false;
        match question.asks() {
            _ if reply == TaskReply::No => {
                self.voice_chat.tasks.question = None;
            }
            Asks::Prompt => {
                question.prompt = text.trim().to_string();
                self.ask_about_task(window, cx);
            }
            Asks::Project => {
                let project = choices.with_names(|names| voice_chat::find_project(text, names));
                match choices.project(project) {
                    Some(project) => {
                        question.project = Some(project);
                        self.ask_about_task(window, cx);
                    }
                    None => question.was_misheard = true,
                }
            }
            Asks::Confirmation => match reply {
                TaskReply::Yes => self.start_spoken_task(window, cx),
                TaskReply::Change { agent, project } => {
                    if let Some(target) = choices.target(agent) {
                        question.target = target;
                    }
                    if let Some(project) = choices.project(project) {
                        question.project = Some(project);
                    }
                }
                TaskReply::No | TaskReply::Unclear => question.was_misheard = true,
            },
        }
        cx.notify();
        true
    }

    #[cfg(test)]
    pub(crate) fn asked_task(&self) -> Option<(String, Option<SharedString>)> {
        let question = self.voice_chat.tasks.question.as_ref()?;
        Some((
            question.prompt.clone(),
            question
                .project
                .as_ref()
                .map(|project| project.name.clone()),
        ))
    }

    /// Asks for what is missing, or for a yes.
    fn ask_about_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.voice_chat.tasks.notice = None;
        let Some(question) = &self.voice_chat.tasks.question else {
            return;
        };
        let agent = question.target.name.clone();
        match (question.asks(), &question.project) {
            (Asks::Prompt, _) => self.tell(
                "Wat moet de taak doen?".into(),
                "What should the task do?".into(),
                cx,
            ),
            (Asks::Project, _) | (_, None) => {
                self.tell("In welk project?".into(), "In which project?".into(), cx)
            }
            (Asks::Confirmation, Some(project)) => {
                if !VoiceChatSettings::get_global(cx).ask_before_starting_tasks {
                    self.start_spoken_task(window, cx);
                    return;
                }
                let project = project.name.clone();
                self.tell(
                    format!("Zal ik deze taak starten in {project}, met {agent}?"),
                    format!("Shall I start this task in {project}, with {agent}?"),
                    cx,
                )
            }
        }
        cx.notify();
    }

    fn tell(&self, dutch: String, english: String, cx: &mut Context<Self>) {
        if let Some(session) = &self.voice_chat.session {
            session.update(cx, |session, cx| session.tell(dutch, english, cx));
        }
    }

    fn start_spoken_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(question) = self.voice_chat.tasks.question.take() else {
            return;
        };
        let Some(project) = question.project else {
            return;
        };
        // The question can still be playing when somebody clicks Start.
        if let Some(session) = &self.voice_chat.session {
            session.update(cx, |session, cx| session.stop_speaking(cx));
        }
        let plan = TaskPlan {
            prompt: question.prompt,
            project,
            target: question.target,
        };
        let id = VoiceTasks::global(cx).update(cx, |tasks, cx| tasks.start(plan, window, cx));
        self.voice_chat.tasks.notice = Some(id);
        self.voice_chat.tasks.hide_notice = Some(cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(STARTED_NOTICE_DURATION)
                .await;
            this.update(cx, |this, cx| this.hide_started_notice(id, cx))
                .log_err();
        }));
        self.tell(
            "De taak is gestart.".into(),
            "The task has started.".into(),
            cx,
        );
        cx.notify();
    }

    fn hide_started_notice(&mut self, id: usize, cx: &mut Context<Self>) {
        let is_under_way = VoiceTasks::global(cx).read(cx).task(id).is_none_or(|task| {
            matches!(
                task.state,
                VoiceTaskState::Starting | VoiceTaskState::Working
            )
        });
        if self.voice_chat.tasks.notice == Some(id) && is_under_way {
            self.voice_chat.tasks.notice = None;
            cx.notify();
        }
    }

    fn handle_task_changed(
        &mut self,
        tasks: &Entity<VoiceTasks>,
        VoiceTaskChanged(id): &VoiceTaskChanged,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let news = tasks.read(cx).task(*id).map(|task| {
            let title = task.plan.title();
            match &task.state {
                VoiceTaskState::Starting | VoiceTaskState::Working => None,
                VoiceTaskState::NeedsInput(_) => Some((
                    format!("Een taak heeft je nodig: {title}."),
                    format!("A task needs you: {title}."),
                )),
                VoiceTaskState::ReadyForReview { .. } => Some((
                    format!("Een taak is klaar om na te kijken: {title}."),
                    format!("A task is ready for review: {title}."),
                )),
                VoiceTaskState::SignIn => Some((
                    "De taak is niet gestart. Je moet eerst inloggen.".to_string(),
                    "The task did not start. You have to sign in first.".to_string(),
                )),
                VoiceTaskState::Failed(_) => Some((
                    format!("Een taak is gestopt: {title}."),
                    format!("A task stopped: {title}."),
                )),
            }
        });
        match news {
            None => {
                if self.voice_chat.tasks.notice == Some(*id) {
                    self.voice_chat.tasks.notice = None;
                }
            }
            Some(None) => {}
            Some(Some((dutch, english))) => {
                self.voice_chat.tasks.notice = Some(*id);
                if VoiceChatSettings::get_global(cx).tell_about_tasks {
                    self.tell(dutch, english, cx);
                }
            }
        }
        cx.notify();
    }

    pub(super) fn render_task_question(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let question = self.voice_chat.tasks.question.as_ref()?;
        let cancel = side_button(
            "task-cancel",
            "Cancel",
            Self::voice_listener(cx, |this, _, cx| {
                this.voice_chat.tasks.question = None;
                cx.notify();
            }),
        );
        let (label, hint) = match question.asks() {
            Asks::Prompt => ("What should the task do?", "Say it in a sentence"),
            Asks::Project => ("In which project?", "Say the name"),
            Asks::Confirmation => ("Start this task?", "Say yes or no"),
        };
        let header = h_flex()
            .w_full()
            .gap_3()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .child(Indicator::dot().color(Color::Accent))
                    .child(Label::new(label).color(Color::Accent)),
            )
            .child(
                div().flex_1().min_w_0().child(
                    Label::new(task_title(&question.prompt))
                        .weight(gpui::FontWeight::SEMIBOLD)
                        .truncate(),
                ),
            )
            .child(if question.was_misheard {
                note(format!("Didn't catch that. {hint}")).color(Color::Warning)
            } else {
                note(hint)
            });
        let choices = match (question.asks(), &question.project) {
            (Asks::Prompt, _) => h_flex().justify_end().child(cancel),
            (Asks::Project, _) | (_, None) => h_flex()
                .flex_wrap()
                .gap_2()
                .children(self.project_buttons(cx))
                .child(cancel),
            (Asks::Confirmation, Some(project)) => h_flex()
                .w_full()
                .items_end()
                .gap_2()
                .child(self.task_menu(
                    "Project",
                    project.name.clone(),
                    |choices| choices.projects.iter().map(|it| it.name.clone()).collect(),
                    |question, choices, index| {
                        question.project = choices.project(Some(index));
                    },
                    cx,
                ))
                .child(self.task_menu(
                    "Agent",
                    question.target.name.clone(),
                    |choices| choices.targets.iter().map(|it| it.name.clone()).collect(),
                    |question, choices, index| {
                        if let Some(target) = choices.target(Some(index)) {
                            question.target = target;
                        }
                    },
                    cx,
                ))
                .child(cancel)
                .child(main_button(
                    "task-start",
                    "Start",
                    Self::voice_listener(cx, Self::start_spoken_task),
                )),
        };
        Some(
            v_flex()
                .w_full()
                .gap_2()
                .child(header)
                .child(choices)
                .into_any_element(),
        )
    }

    fn project_buttons(&self, cx: &mut Context<Self>) -> Vec<Button> {
        let mut projects: Vec<SharedString> = Vec::new();
        let recent = self
            .voice_chat
            .tasks
            .recent_projects
            .iter()
            .map(|recent| recent.project_group_key())
            .filter(|key| key.host().is_none())
            .map(|key| key.display_name(&Default::default()));
        for name in recent {
            if !projects.contains(&name) {
                projects.push(name);
            }
        }
        projects
            .into_iter()
            .take(PROJECT_BUTTONS)
            .map(|name| {
                Button::new(
                    SharedString::from(format!("task-project-{name}")),
                    name.clone(),
                )
                .size(ButtonSize::Medium)
                .style(ButtonStyle::Outlined)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let project = this.task_choices(window, cx).and_then(|choices| {
                        choices
                            .projects
                            .into_iter()
                            .find(|project| project.name == name)
                    });
                    if let Some(question) = &mut this.voice_chat.tasks.question {
                        question.project = project;
                    }
                    this.ask_about_task(window, cx);
                }))
            })
            .collect()
    }

    fn task_menu(
        &self,
        label: &'static str,
        current: SharedString,
        names: fn(&Choices) -> Vec<SharedString>,
        select: fn(&mut TaskQuestion, &Choices, usize),
        cx: &mut Context<Self>,
    ) -> Div {
        let this = cx.weak_entity();
        let selected = current.clone();
        let menu = PopoverMenu::new(label)
            .full_width(true)
            .trigger(
                Button::new(SharedString::from(format!("task-{label}")), current)
                    .full_width()
                    .size(ButtonSize::Medium)
                    .style(ButtonStyle::Outlined)
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
            )
            .anchor(gpui::Anchor::BottomLeft)
            .menu(move |window, cx| {
                let choices = Rc::new(this.upgrade()?.read(cx).task_choices(window, cx)?);
                let this = this.clone();
                let selected = selected.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    for (index, name) in names(&choices).into_iter().enumerate() {
                        let this = this.clone();
                        let choices = choices.clone();
                        let is_selected = name == selected;
                        menu = menu.toggleable_entry(
                            name,
                            is_selected,
                            IconPosition::Start,
                            None,
                            move |_, cx| {
                                this.update(cx, |this, cx| {
                                    if let Some(question) = &mut this.voice_chat.tasks.question {
                                        select(question, &choices, index);
                                    }
                                    cx.notify();
                                })
                                .log_err();
                            },
                        );
                    }
                    menu
                }))
            });
        v_flex()
            .flex_1()
            .min_w_0()
            .gap_1()
            .child(note(label))
            .child(menu)
    }

    pub(super) fn render_task_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let id = self.voice_chat.tasks.notice?;
        let session = self.voice_chat.session.as_ref()?.read(cx);
        if session.status() == VoiceStatus::Hearing {
            return None;
        }
        let is_muted = session.is_muted();
        let tasks = VoiceTasks::global(cx);
        let task = tasks.read(cx).task(id)?;
        let title = task.plan.title();
        let details: SharedString = format!(
            "{title}: {}, {}",
            task.plan.project.name, task.plan.target.name
        )
        .into();
        let agent = task.plan.target.name.clone();
        let state = task.state.clone();

        let open = move |label, cx: &mut Context<Self>| {
            (
                label,
                Self::voice_listener(cx, move |_, window, cx| {
                    VoiceTasks::global(cx).update(cx, |tasks, cx| tasks.open(id, window, cx))
                }),
            )
        };
        let later = |cx: &mut Context<Self>| {
            side_button(
                "task-later",
                "Later",
                Self::voice_listener(cx, |this, _, cx| {
                    this.voice_chat.tasks.notice = None;
                    cx.notify();
                }),
            )
        };
        let other_agent = |cx: &mut Context<Self>| {
            side_button(
                "task-other-agent",
                "Other agent",
                Self::voice_listener(cx, move |this, window, cx| {
                    let plan = VoiceTasks::global(cx)
                        .update(cx, |tasks, cx| tasks.take_back(id, window, cx));
                    if let Some(plan) = plan {
                        this.voice_chat.tasks.notice = None;
                        this.voice_chat.tasks.question = Some(TaskQuestion {
                            prompt: plan.prompt,
                            target: plan.target,
                            project: Some(plan.project),
                            was_misheard: false,
                        });
                    }
                    cx.notify();
                }),
            )
        };
        let main = |(label, on_click)| main_button("task-open", label, on_click);
        Some(match state {
            VoiceTaskState::Starting | VoiceTaskState::Working => {
                let (label, on_click) = open("Open", cx);
                row(
                    message("Task started", Color::Success, details),
                    [
                        side_button("task-open", label, on_click),
                        self.mute_button(is_muted, cx),
                        self.end_voice_button("End", cx),
                    ],
                )
            }
            VoiceTaskState::NeedsInput(question) => row(
                message(
                    format!("{title} needs your input"),
                    Color::Warning,
                    question,
                ),
                [main(open("Open", cx)), later(cx)],
            ),
            VoiceTaskState::ReadyForReview { changed_files } => row(
                message(
                    format!("{title} is ready for review"),
                    Color::Accent,
                    match changed_files {
                        0 => "No files changed".to_string(),
                        1 => "1 file changed".to_string(),
                        count => format!("{count} files changed"),
                    },
                ),
                [main(open("Open", cx)), later(cx)],
            ),
            VoiceTaskState::SignIn => row(
                message(
                    "Task not started",
                    Color::Error,
                    format!("{title}: {} is not signed in.", agent),
                ),
                [other_agent(cx), main(open("Sign in", cx))],
            ),
            VoiceTaskState::Failed(error) => row(
                message("Task stopped", Color::Error, format!("{title}: {error}")),
                [other_agent(cx), main(open("Open", cx))],
            ),
        })
    }
}
