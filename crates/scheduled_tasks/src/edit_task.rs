//! The form to make or change a task.

use anyhow::{Result, bail};
use chrono::{Local, NaiveTime, Utc, Weekday};
use editor::{Editor, EditorEvent, EditorMode};
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, FocusHandle, Focusable, Render, Subscription,
    Task as Job, Window, prelude::*,
};
use pc_link::PcKind;
use pc_sync::PcSync;
use settings::SoftWrap;
use ui::{
    Callout, Checkbox, Severity, ToggleButtonGroup, ToggleButtonGroupStyle, ToggleButtonSimple,
    ToggleState, prelude::*,
};

use crate::{
    ScheduledTasks,
    models::{self, ModelChoice},
    schedule::{Repeat, WhenOff},
    store::{Task, TaskProject, needs_own_copy},
    texts,
};
use agent_settings::May;
use my_pcs_ui::{buttons, main_button, note, side_button};

const DAYS: [Weekday; 7] = [
    Weekday::Mon,
    Weekday::Tue,
    Weekday::Wed,
    Weekday::Thu,
    Weekday::Fri,
    Weekday::Sat,
    Weekday::Sun,
];

pub(crate) struct Closed;

pub(crate) struct EditTask {
    tasks: Entity<ScheduledTasks>,
    task: Task,
    is_new: bool,
    name: Entity<Editor>,
    prompt: Entity<Editor>,
    time: Entity<Editor>,
    projects: Vec<TaskProject>,
    models: Vec<ModelChoice>,
    problem: Option<SharedString>,
    /// Deleting asks for a second click.
    is_deleting: bool,
    _finding_projects: Job<()>,
    _saving: Job<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<Closed> for EditTask {}

impl Focusable for EditTask {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.name.focus_handle(cx)
    }
}

fn new_task(runs_on: PcKind) -> Task {
    let now = Utc::now();
    Task {
        id: uuid::Uuid::new_v4().to_string(),
        name: String::new(),
        prompt: String::new(),
        projects: Vec::new(),
        repeat: Repeat::EveryDay,
        time: NaiveTime::from_hms_opt(8, 0, 0).unwrap_or_default(),
        runs_on,
        model: String::new(),
        model_name: String::new(),
        when_off: WhenOff::RunOnce,
        get_commits: true,
        may: May::default(),
        counts_from: now,
        changed_at: now,
        is_deleted: false,
    }
}

pub(crate) fn parse_time(text: &str) -> Option<NaiveTime> {
    let (hours, minutes) = text.trim().split_once([':', '.'])?;
    NaiveTime::from_hms_opt(hours.trim().parse().ok()?, minutes.trim().parse().ok()?, 0)
}

impl EditTask {
    pub fn new(
        tasks: Entity<ScheduledTasks>,
        task: Option<Task>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let is_new = task.is_none();
        let mut task = task.unwrap_or_else(|| new_task(tasks.read(cx).server_pc(cx)));
        let current = (!task.model.is_empty()).then(|| ModelChoice {
            id: task.model.clone(),
            name: task.model_name.clone().into(),
        });
        let models = models::choices(current, cx);
        if task.model.is_empty()
            && let Some(model) = models.first()
        {
            task.model = model.id.clone();
            task.model_name = model.name.to_string();
        }
        let mut line = |placeholder: &str, text: &str, cx: &mut Context<Self>| {
            cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text(placeholder, window, cx);
                editor.set_text(text, window, cx);
                editor
            })
        };
        let name = line("Morning summary", &task.name, cx);
        let time = line("08:00", &task.time.format("%H:%M").to_string(), cx);
        let prompt = cx.new(|cx| {
            let mut editor = Editor::auto_height(3, 14, window, cx);
            editor.set_placeholder_text(
                "Summarize what changed since the last time. For each project, say what is done \
                 and what is still open.",
                window,
                cx,
            );
            editor.set_soft_wrap_mode(SoftWrap::EditorWidth, cx);
            editor.set_text(task.prompt.clone(), window, cx);
            editor
        });
        let clear_problem =
            |this: &mut Self, _: Entity<Editor>, event: &EditorEvent, cx: &mut Context<Self>| {
                if matches!(event, EditorEvent::BufferEdited) && this.problem.take().is_some() {
                    cx.notify();
                }
            };
        let subscriptions = [&name, &time, &prompt]
            .map(|editor| cx.subscribe(editor, clear_problem))
            .into();
        let finding_projects = Self::find_projects(cx);
        name.focus_handle(cx).focus(window, cx);
        Self {
            projects: task.projects.clone(),
            tasks,
            task,
            is_new,
            name,
            prompt,
            time,
            models,
            problem: None,
            is_deleting: false,
            _finding_projects: finding_projects,
            _saving: Job::ready(()),
            _subscriptions: subscriptions,
        }
    }

    fn find_projects(cx: &mut Context<Self>) -> Job<()> {
        // Zed cannot read the project list of a window while it handles a click in
        // that window, so this waits until that is done.
        cx.spawn(async move |this, cx| {
            let found = cx.update(|cx| {
                let sync = PcSync::global(cx)?;
                Some(sync.read(cx).describe(PcSync::project_list(cx), cx))
            });
            let Some(found) = found else {
                return;
            };
            let found = found.await;
            this.update(cx, |this, cx| {
                for (_, folders) in found {
                    let names: Vec<&str> =
                        folders.iter().map(|folder| folder.name.as_str()).collect();
                    let project = TaskProject {
                        name: names.join(", "),
                        folders,
                    };
                    if !this.projects.iter().any(|known| known.is_same(&project)) {
                        this.projects.push(project);
                    }
                }
                this.projects
                    .sort_by_cached_key(|project| project.name.to_lowercase());
                cx.notify();
            })
            .ok();
        })
    }

    fn filled_in(&self, cx: &App) -> Result<Task> {
        let mut task = self.task.clone();
        task.name = self.name.read(cx).text(cx).trim().to_string();
        task.prompt = self.prompt.read(cx).text(cx).trim().to_string();
        if task.name.is_empty() {
            bail!("Give the task a name.");
        }
        if task.prompt.is_empty() {
            bail!("Write what the agent should do.");
        }
        if task.projects.is_empty() {
            bail!("Choose at least one project.");
        }
        if needs_own_copy(task.may)
            && task
                .projects
                .iter()
                .any(|project| project.folders.len() != 1)
        {
            bail!("A task can only change a project that has one folder.");
        }
        let Some(time) = parse_time(&self.time.read(cx).text(cx)) else {
            bail!("Write the time like 08:00.");
        };
        task.time = time;
        if task.model.is_empty() {
            bail!("There is no model yet. Add one in Settings, under LLM Providers.");
        }
        Ok(task)
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        let task = match self.filled_in(cx) {
            Ok(task) => task,
            Err(problem) => {
                self.problem = Some(problem.to_string().into());
                cx.notify();
                return;
            }
        };
        let is_here = self.tasks.read(cx).this_pc(cx) == task.runs_on;
        if !(is_here && task.may.run_commands && task.model != models::CLAUDE) {
            self.save_task(task, cx);
            return;
        }
        let checking = cx.background_spawn(task_chats::check_sandbox(std::env::temp_dir()));
        self._saving = cx.spawn(async move |this, cx| {
            let result = checking.await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.save_task(task, cx),
                Err(problem) => {
                    this.problem = Some(texts::sentence(&problem.to_string()).into());
                    cx.notify();
                }
            })
            .ok();
        });
    }

    fn save_task(&mut self, task: Task, cx: &mut Context<Self>) {
        self.tasks.update(cx, |tasks, cx| tasks.save_task(task, cx));
        cx.emit(Closed);
    }

    fn delete(&mut self, cx: &mut Context<Self>) {
        if !self.is_deleting {
            self.is_deleting = true;
            cx.notify();
            return;
        }
        self.tasks
            .update(cx, |tasks, cx| tasks.delete_task(&self.task.id, cx));
        cx.emit(Closed);
    }

    fn toggle_project(&mut self, project: &TaskProject, cx: &mut Context<Self>) {
        let before = self.task.projects.len();
        self.task.projects.retain(|chosen| !chosen.is_same(project));
        if self.task.projects.len() == before {
            if needs_own_copy(self.task.may) {
                self.task.projects.clear();
            }
            self.task.projects.push(project.clone());
        }
        self.problem = None;
        cx.notify();
    }

    fn choice(
        &self,
        label: impl Into<SharedString>,
        change: impl Fn(&mut Task) + 'static,
        cx: &Context<Self>,
    ) -> ToggleButtonSimple {
        ToggleButtonSimple::new(
            label,
            cx.listener(move |this, _, _, cx| {
                change(&mut this.task);
                cx.notify();
            }),
        )
    }

    fn render_projects(&self, cx: &Context<Self>) -> AnyElement {
        if self.projects.is_empty() {
            return note("Open a project first.").into_any_element();
        }
        h_flex()
            .flex_wrap()
            .gap_x_5()
            .gap_y_1()
            .children(self.projects.iter().enumerate().map(|(index, project)| {
                let is_chosen = self
                    .task
                    .projects
                    .iter()
                    .any(|chosen| chosen.is_same(project));
                let clicked = project.clone();
                Checkbox::new(("task-project", index), ToggleState::from(is_chosen))
                    .label(project.name.clone())
                    .on_click(cx.listener(move |this, _, _, cx| this.toggle_project(&clicked, cx)))
            }))
            .into_any_element()
    }

    fn render_may(&self, cx: &Context<Self>) -> AnyElement {
        let may = self.task.may;
        let is_claude = self.task.model == models::CLAUDE;
        let row = |id: &'static str,
                   label: &'static str,
                   explanation: &'static str,
                   is_on: bool,
                   change: fn(&mut May)| {
            v_flex()
                .child(
                    Checkbox::new(id, ToggleState::from(is_on))
                        .label(label)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            change(&mut this.task.may);
                            if needs_own_copy(this.task.may) {
                                this.task.projects.truncate(1);
                            }
                            cx.notify();
                        })),
                )
                .child(div().pl_6().child(note(explanation)))
        };
        let warning = if is_claude && may.run_commands {
            Some(
                "Commands of Claude can reach your whole PC. With Qwen or GPT they can only \
                 write in the copy.",
            )
        } else if may.use_internet && needs_own_copy(may) {
            Some(
                "A web page can try to mislead the agent. Look at the changes well before you \
                 approve them.",
            )
        } else {
            None
        };
        v_flex()
            .gap_2()
            .child(note("It can always read files. Everything else is off until you turn it on."))
            .child(row(
                "may-change",
                "Change files",
                "In its own copy of the project. Nothing goes into your project until you approve it.",
                may.change_files,
                |may| may.change_files = !may.change_files,
            ))
            .child(row(
                "may-run",
                "Run commands",
                "Such as the tests. It does not ask first, because nobody is there.",
                may.run_commands,
                |may| may.run_commands = !may.run_commands,
            ))
            .child(row(
                "may-internet",
                "Use the internet",
                "Search and read pages.",
                may.use_internet,
                |may| may.use_internet = !may.use_internet,
            ))
            .children(warning.map(|text| {
                Callout::new()
                    .severity(Severity::Warning)
                    .icon(IconName::Warning)
                    .title(text)
            }))
            .into_any_element()
    }

    fn render_repeat(&self, cx: &Context<Self>) -> AnyElement {
        let today = chrono::Datelike::weekday(&Local::now().date_naive());
        let chosen_day = match self.task.repeat {
            Repeat::OnceAWeek(day) => Some(day),
            _ => None,
        };
        let selected = match self.task.repeat {
            Repeat::EveryDay => 0,
            Repeat::Weekdays => 1,
            Repeat::OnceAWeek(_) => 2,
        };
        v_flex()
            .gap_1p5()
            .child(group(
                "task-repeat",
                [
                    self.choice("Every day", |task| task.repeat = Repeat::EveryDay, cx),
                    self.choice("Weekdays", |task| task.repeat = Repeat::Weekdays, cx),
                    self.choice(
                        "Once a week",
                        move |task| {
                            if !matches!(task.repeat, Repeat::OnceAWeek(_)) {
                                task.repeat = Repeat::OnceAWeek(today);
                            }
                        },
                        cx,
                    ),
                ],
                selected,
            ))
            .children(chosen_day.map(|chosen| {
                group(
                    "task-day",
                    DAYS.map(|day| {
                        self.choice(
                            texts::weekday(day),
                            move |task| task.repeat = Repeat::OnceAWeek(day),
                            cx,
                        )
                    }),
                    DAYS.iter().position(|day| *day == chosen).unwrap_or(0),
                )
            }))
            .into_any_element()
    }

    fn render_model(&self, cx: &Context<Self>) -> AnyElement {
        let mut choices: Vec<ToggleButtonSimple> = self
            .models
            .iter()
            .map(|model| {
                let chosen = model.clone();
                self.choice(
                    model.name.clone(),
                    move |task| {
                        task.model = chosen.id.clone();
                        task.model_name = chosen.name.to_string();
                    },
                    cx,
                )
            })
            .collect();
        let selected = self
            .models
            .iter()
            .position(|model| model.id == self.task.model)
            .unwrap_or(0);
        choices.truncate(3);
        let choices = match <[ToggleButtonSimple; 3]>::try_from(choices) {
            Ok(three) => group("task-model", three, selected),
            Err(choices) => match <[ToggleButtonSimple; 2]>::try_from(choices) {
                Ok(two) => group("task-model", two, selected),
                Err(choices) => match <[ToggleButtonSimple; 1]>::try_from(choices) {
                    Ok(one) => group("task-model", one, selected),
                    Err(_) => {
                        return note("Add a model in Settings, under LLM Providers.")
                            .into_any_element();
                    }
                },
            },
        };
        let explanation = if models::is_local(&self.task.model) {
            let tasks = self.tasks.read(cx);
            let task_pc = tasks.pc_of(&self.task, cx);
            match my_pcs_ui::local_model_runs_on(cx).filter(|_| tasks.has_other_pc(cx)) {
                Some(pc) if pc == task_pc => {
                    format!("Runs on the {}. Uses no subscription.", pc.lowercase())
                }
                Some(pc) => format!(
                    "{} runs on the {}, so both PCs must be on.",
                    self.task
                        .model_name
                        .split(['-', ' '])
                        .next()
                        .unwrap_or("The model"),
                    pc.lowercase()
                ),
                None => "A local model. Uses no subscription.".into(),
            }
        } else {
            match models::subscription(&self.task.model) {
                Some(name) if self.task.model == models::CLAUDE => format!(
                    "Uses your {name} subscription. {name} must be signed in on the {}.",
                    self.task.runs_on.lowercase()
                ),
                Some(name) => format!("Uses your {name} subscription."),
                None => "Each run can cost money.".into(),
            }
        };
        v_flex()
            .gap_1p5()
            .child(choices)
            .child(note(explanation))
            .into_any_element()
    }
}

fn group<const COUNT: usize>(
    id: &'static str,
    choices: [ToggleButtonSimple; COUNT],
    selected: usize,
) -> AnyElement {
    h_flex()
        .child(
            ToggleButtonGroup::single_row(id, choices)
                .selected_index(selected)
                .style(ToggleButtonGroupStyle::Outlined)
                .auto_width(),
        )
        .into_any_element()
}

fn section(label: &'static str, content: impl IntoElement) -> Div {
    v_flex()
        .gap_1p5()
        .child(Label::new(label).weight(gpui::FontWeight::SEMIBOLD))
        .child(content)
}

fn field(editor: &Entity<Editor>, cx: &App) -> Div {
    let colors = cx.theme().colors();
    let is_line = matches!(editor.read(cx).mode(), EditorMode::SingleLine);
    div()
        .w_full()
        .px_2()
        .map(|this| if is_line { this.py_1p5() } else { this.py_2() })
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.editor_background)
        .child(editor.clone())
}

impl Render for EditTask {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let pc = self.task.runs_on;
        let other = pc.other().lowercase();
        let has_other_pc = self.tasks.read(cx).has_other_pc(cx);
        let runs_on = has_other_pc.then(|| {
            let name = pc.lowercase();
            let explanation = if pc == self.tasks.read(cx).server_pc(cx) {
                format!(
                    "Runs even when the {other} is off. The {name} must be awake with Zed open."
                )
            } else {
                format!("Runs only when the {name} is on with Zed open.")
            };
            section(
                "Runs on",
                v_flex()
                    .gap_1p5()
                    .child(group(
                        "task-runs-on",
                        [
                            self.choice("Laptop", |task| task.runs_on = PcKind::Laptop, cx),
                            self.choice("Desktop", |task| task.runs_on = PcKind::Desktop, cx),
                        ],
                        match pc {
                            PcKind::Laptop => 0,
                            PcKind::Desktop => 1,
                        },
                    ))
                    .child(note(explanation)),
            )
        });
        let (off_index, off_explanation) = match self.task.when_off {
            WhenOff::RunOnce => (0, "One run for everything you missed, up to 7 days back."),
            WhenOff::Skip => (1, "Waits for the next normal time."),
        };
        let (commits_index, commits_explanation) = if self.task.get_commits {
            (0, "Runs git fetch. Your files do not change.")
        } else {
            (
                1,
                "The summary can miss work you pushed from your other PC.",
            )
        };
        v_flex()
            .gap_4()
            .child(
                Headline::new(if self.is_new { "New task" } else { "Edit task" })
                    .size(HeadlineSize::Large),
            )
            .child(section("Name", field(&self.name, cx)))
            .child(section(
                "What should the agent do?",
                field(&self.prompt, cx),
            ))
            .child(section("What may it do?", self.render_may(cx)))
            .child(section(
                if needs_own_copy(self.task.may) {
                    "Project"
                } else {
                    "Projects"
                },
                v_flex().gap_1p5().child(self.render_projects(cx)).when(
                    needs_own_copy(self.task.may),
                    |this| {
                        this.child(note(
                            "A task that changes files or runs commands works in one project.",
                        ))
                    },
                ),
            ))
            .child(
                h_flex()
                    .gap_8()
                    .items_start()
                    .child(section("Repeat", self.render_repeat(cx)))
                    .child(section(
                        "Time",
                        div().w(rems(6.)).child(field(&self.time, cx)),
                    )),
            )
            .children(runs_on)
            .child(section("Agent", self.render_model(cx)))
            .child(section(
                "If that PC is off",
                v_flex()
                    .gap_1p5()
                    .child(group(
                        "task-when-off",
                        [
                            self.choice(
                                "Run once when it is back",
                                |task| task.when_off = WhenOff::RunOnce,
                                cx,
                            ),
                            self.choice("Skip it", |task| task.when_off = WhenOff::Skip, cx),
                        ],
                        off_index,
                    ))
                    .child(note(off_explanation)),
            ))
            .child(section(
                "New commits",
                v_flex()
                    .gap_1p5()
                    .child(group(
                        "task-commits",
                        [
                            self.choice("Get before each run", |task| task.get_commits = true, cx),
                            self.choice("Do not get", |task| task.get_commits = false, cx),
                        ],
                        commits_index,
                    ))
                    .child(note(commits_explanation)),
            ))
            .children(self.problem.clone().map(|problem| {
                Callout::new()
                    .severity(Severity::Warning)
                    .icon(IconName::Warning)
                    .title(problem)
            }))
            .child(
                h_flex()
                    .justify_between()
                    .child(buttons([
                        main_button("save-task", "Save")
                            .on_click(cx.listener(|this, _, _, cx| this.save(cx))),
                        side_button("cancel-task", "Cancel")
                            .on_click(cx.listener(|_, _, _, cx| cx.emit(Closed))),
                    ]))
                    .when(!self.is_new, |this| {
                        let label = if self.is_deleting {
                            "Click again to delete"
                        } else {
                            "Delete"
                        };
                        this.child(
                            side_button("delete-task", label)
                                .color(if self.is_deleting {
                                    Color::Error
                                } else {
                                    Color::Default
                                })
                                .on_click(cx.listener(|this, _, _, cx| this.delete(cx))),
                        )
                    }),
            )
    }
}
