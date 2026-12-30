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
    store::{Task, TaskProject},
    texts,
};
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
        let mut task = task.unwrap_or_else(|| {
            let tasks = tasks.read(cx);
            new_task(if tasks.has_other_pc(cx) {
                PcKind::Laptop
            } else {
                tasks.this_pc(cx)
            })
        });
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
        match self.filled_in(cx) {
            Ok(task) => {
                self.tasks.update(cx, |tasks, cx| tasks.save_task(task, cx));
                cx.emit(Closed);
            }
            Err(problem) => {
                self.problem = Some(problem.to_string().into());
                cx.notify();
            }
        }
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
            match (
                self.tasks.read(cx).has_other_pc(cx),
                self.tasks.read(cx).pc_of(&self.task, cx),
            ) {
                (true, PcKind::Laptop) => "Runs on the laptop. Uses no subscription.".into(),
                (true, PcKind::Desktop) => "Qwen runs on the laptop, so both PCs must be on."
                    .replace(
                        "Qwen",
                        self.task
                            .model_name
                            .split(['-', ' '])
                            .next()
                            .unwrap_or("The model"),
                    ),
                (false, _) => "A local model. Uses no subscription.".into(),
            }
        } else {
            match models::subscription(&self.task.model) {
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
            let explanation = match pc {
                PcKind::Laptop => format!(
                    "Runs even when the {other} is off. The laptop must be awake with Zed open."
                ),
                PcKind::Desktop => "Runs only when the desktop is on with Zed open.".into(),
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
            .child(section("Projects", self.render_projects(cx)))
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
            .child(section("Model", self.render_model(cx)))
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
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Icon::new(IconName::Lock)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .child(note(
                        "Read only. The agent cannot change files or run commands.",
                    )),
            )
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
