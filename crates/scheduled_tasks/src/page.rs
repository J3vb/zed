//! The page "Scheduled tasks" in the left menu.

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, Render, Subscription, Task as Job,
    Window, prelude::*,
};
use my_pcs_ui::{buttons, card, line, main_button, note, side_button};
use task_chats::TaskGroup;
use ui::{Callout, Severity, prelude::*};
use workspace::Workspace;

use crate::{
    Missed, ScheduledTasks, chat_notes,
    edit_task::{Closed, EditTask},
    models,
    store::{Run, RunState, Task, needs_own_copy},
    texts,
};

const MAX_RECENT_RUNS: usize = 12;

pub struct ScheduledTasksPage {
    focus_handle: FocusHandle,
    tasks: Entity<ScheduledTasks>,
    form: Option<(Entity<EditTask>, Subscription)>,
    problem: Option<SharedString>,
    _subscription: Subscription,
}

impl Focusable for ScheduledTasksPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl ScheduledTasksPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_some() {
            return;
        }
        let Some(tasks) = ScheduledTasks::global(cx) else {
            return;
        };
        let page = cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            _subscription: cx.observe(&tasks, |_, _, cx| cx.notify()),
            tasks,
            form: None,
            problem: None,
        });
        workspace.show_page(page, window, cx);
    }

    fn edit(&mut self, task: Option<Task>, window: &mut Window, cx: &mut Context<Self>) {
        let tasks = self.tasks.clone();
        let form = cx.new(|cx| EditTask::new(tasks, task, window, cx));
        let closed = cx.subscribe_in(&form, window, |this, _, _: &Closed, window, cx| {
            this.form = None;
            this.focus_handle.focus(window, cx);
            cx.notify();
        });
        self.problem = None;
        self.form = Some((form, closed));
        cx.notify();
    }

    /// Shows what went wrong on the page.
    fn follow(&mut self, job: Job<anyhow::Result<()>>, cx: &mut Context<Self>) {
        self.problem = None;
        cx.spawn(async move |this, cx| {
            if let Err(error) = job.await {
                this.update(cx, |this, cx| {
                    this.problem = Some(texts::sentence(&format!("{error:#}")).into());
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    fn open_chat(&mut self, session: String, window: &mut Window, cx: &mut Context<Self>) {
        let opening = chat_notes::open_chat(session, window, cx);
        self.follow(opening, cx);
    }

    fn chat_button(
        &self,
        id: impl Into<ElementId>,
        label: &'static str,
        run: &Run,
        cx: &Context<Self>,
    ) -> Option<Button> {
        let session = run.session.clone()?;
        Some(
            side_button(id, label).on_click(cx.listener(move |this, _, window, cx| {
                this.open_chat(session.clone(), window, cx);
            })),
        )
    }

    fn render_missed(&self, index: usize, missed: &Missed, cx: &Context<Self>) -> AnyElement {
        let tasks = self.tasks.read(cx);
        let off = missed.pc_off.lowercase();
        let this_pc = tasks.this_pc(cx);
        let other_model = models::in_place_of(&missed.task.model, cx);
        let is_local = models::is_local(&missed.task.model);
        let when = if is_local && missed.pc_off == my_pcs_ui::model_pc(cx) {
            format!(
                "It runs once when the {off} is back. {} is not available until then.",
                missed.task.model_name
            )
        } else {
            format!("It runs once when the {off} is back.")
        };
        let or = other_model
            .as_ref()
            .map(|model| match models::subscription(&model.id) {
                Some(name) => {
                    format!("Or run it on this PC now, with your {name} subscription.")
                }
                None if models::is_local(&model.id) => "Or run it on this PC now.".to_string(),
                None => format!(
                    "Or run it on this PC now, with {}. It can cost money.",
                    model.name
                ),
            });
        let wait = {
            let missed = missed.clone();
            side_button(("wait", index), format!("Wait for the {off}")).on_click(cx.listener(
                move |this, _, _, cx| {
                    this.tasks.update(cx, |tasks, cx| tasks.wait(&missed, cx));
                },
            ))
        };
        let run_here = other_model.map(|model| {
            let missed = missed.clone();
            main_button(("run-here", index), format!("Run here with {}", model.name)).on_click(
                cx.listener(move |this, _, _, cx| {
                    let model = model.id.clone();
                    this.tasks
                        .update(cx, |tasks, cx| tasks.run_here(&missed, model, cx));
                }),
            )
        });
        let title = if missed.task_pc_is(this_pc) {
            format!(
                "{} did not run. Its model is on the {off}, and that is off.",
                missed.task.name
            )
        } else {
            format!("{} did not run. The {off} is off.", missed.task.name)
        };
        card(cx)
            .border_color(cx.theme().status().warning_border)
            .bg(cx.theme().status().warning_background.opacity(0.2))
            .child(
                h_flex()
                    .items_start()
                    .gap_3()
                    .child(
                        div().pt_0p5().child(
                            Icon::new(IconName::Warning)
                                .size(IconSize::Small)
                                .color(Color::Warning),
                        ),
                    )
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD))
                            .child(Label::new(when))
                            .children(or.map(Label::new)),
                    ),
            )
            .child(buttons([wait].into_iter().chain(run_here)).pl_7())
            .into_any_element()
    }

    fn render_task(
        &self,
        index: usize,
        task: &Task,
        missed: Option<&Missed>,
        cx: &Context<Self>,
    ) -> AnyElement {
        let tasks = self.tasks.read(cx);
        let now = tasks.now(cx);
        let runs = tasks.store().runs_of(&task.id);
        let last = runs.first().copied();
        let active = last.filter(|run| run.state.is_active());
        let next = tasks.next_time(task, cx).map_or(String::new(), |time| {
            format!("Next run: {}", texts::moment(time, now))
        });

        let (group, third_line, third_color) = if let Some(run) = active {
            match run.state {
                RunState::NeedsInput => (
                    TaskGroup::NeedsYourInput,
                    "The agent asks you something. Open the chat to answer.".into(),
                    Color::Warning,
                ),
                _ => (TaskGroup::Working, texts::started(run), Color::Default),
            }
        } else if let Some(RunState::Review(changes)) = last.map(|run| &run.state) {
            (
                TaskGroup::ReadyForReview,
                format!(
                    "{}. The next run waits for your review.",
                    texts::changes(changes)
                ),
                Color::Accent,
            )
        } else if let Some(missed) = missed {
            let moment = texts::moment(missed.at, now);
            if missed.is_waiting {
                (
                    TaskGroup::Waiting,
                    format!("Runs once when the {} is back", missed.pc_off.lowercase()),
                    Color::Muted,
                )
            } else {
                (
                    TaskGroup::NeedsYourInput,
                    format!("Should have run {moment}"),
                    Color::Warning,
                )
            }
        } else if tasks.is_wanted(&task.id) {
            (
                TaskGroup::Waiting,
                if models::is_available_now(&task.model, cx) {
                    "Runs after the task that is working now.".to_string()
                } else {
                    format!("Runs when {} is ready.", task.model_name)
                },
                Color::Muted,
            )
        } else {
            match last.map(|run| &run.state) {
                None => (TaskGroup::Waiting, next, Color::Muted),
                Some(RunState::Done) => (TaskGroup::Done, next, Color::Muted),
                Some(_) => (
                    TaskGroup::NeedsYourInput,
                    last.map(texts::result).unwrap_or_default(),
                    Color::Warning,
                ),
            }
        };

        let run_now = {
            let id = task.id.clone();
            let is_reachable = tasks.pc_of(task, cx) == tasks.this_pc(cx) || tasks.is_connected(cx);
            side_button(("run-now", index), "Run now")
                .disabled(!is_reachable)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let job = this.tasks.update(cx, |tasks, cx| tasks.run_now(&id, cx));
                    this.follow(job, cx);
                }))
        };
        let edit = {
            let task = task.clone();
            side_button(("edit-task", index), "Edit").on_click(
                cx.listener(move |this, _, window, cx| this.edit(Some(task.clone()), window, cx)),
            )
        };
        let mut actions: Vec<Button> = Vec::new();
        if let Some(run) = active {
            actions.extend(self.chat_button(("open-chat", index), "Open chat", run, cx));
            let id = run.id.clone();
            let is_reachable = run.pc == tasks.this_pc(cx) || tasks.is_connected(cx);
            actions.push(
                side_button(("stop-run", index), "Stop")
                    .disabled(!is_reachable)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let job = this.tasks.update(cx, |tasks, cx| tasks.stop(&id, cx));
                        this.follow(job, cx);
                    })),
            );
        } else {
            if let Some(run) = last {
                let label = match run.state {
                    RunState::Done if needs_own_copy(task.may) => "Open last chat",
                    RunState::Done => "Open last summary",
                    _ => "Open chat",
                };
                if let (RunState::Review(_), Some(work)) = (&run.state, run.work) {
                    actions.push(main_button(("review", index), "Review changes").on_click(
                        cx.listener(move |this, _, window, cx| {
                            let job = orchestrator_ui::review(work, window, cx);
                            this.follow(job, cx);
                        }),
                    ));
                }
                actions.extend(self.chat_button(("open-chat", index), label, run, cx));
            }
            if missed.is_none()
                && !tasks.is_wanted(&task.id)
                && !last.is_some_and(|run| matches!(run.state, RunState::Review(_)))
            {
                actions.push(run_now);
            }
            actions.push(edit);
        }

        card(cx)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(Label::new(task.name.clone()).weight(gpui::FontWeight::SEMIBOLD))
                            .child(
                                Label::new(group.label())
                                    .size(LabelSize::Small)
                                    .color(group.color(cx)),
                            ),
                    )
                    .child(Label::new(texts::schedule(task, tasks.pc_of(task, cx))))
                    .child(note(texts::projects(task)))
                    .child(
                        Label::new(third_line)
                            .size(LabelSize::Small)
                            .color(third_color),
                    ),
            )
            .child(buttons(actions))
            .into_any_element()
    }

    fn render_runs(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let tasks = self.tasks.read(cx);
        let now = tasks.now(cx);
        let store = tasks.store();
        let listed = store.listed_tasks();
        let mut runs: Vec<&Run> = store
            .runs
            .values()
            .filter(|run| !run.state.is_active())
            .collect();
        if runs.is_empty() {
            return None;
        }
        runs.sort_by_key(|run| std::cmp::Reverse(run.started_at));
        let rows = runs
            .into_iter()
            .take(MAX_RECENT_RUNS)
            .enumerate()
            .map(|(index, run)| {
                // With one task it is clear which one it was.
                let name = (listed.len() > 1)
                    .then(|| store.tasks.get(&run.task_id))
                    .flatten()
                    .map(|task| format!("{}. ", task.name))
                    .unwrap_or_default();
                let session = run.session.clone();
                v_flex().child(line(cx)).child(
                    h_flex()
                        .py_1p5()
                        .gap_4()
                        .child(
                            div()
                                .w(rems(8.))
                                .child(Label::new(texts::short_moment(run.started_at, now))),
                        )
                        .child(
                            div()
                                .w(rems(5.))
                                .child(Label::new(run.pc.label()).color(Color::Muted)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(Label::new(format!("{name}{}", texts::result(run)))),
                        )
                        .children(session.map(|session| {
                            Button::new(("open-run", index), "Open chat")
                                .color(Color::Accent)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.open_chat(session.clone(), window, cx);
                                }))
                        })),
                )
            })
            .collect::<Vec<_>>();
        Some(
            v_flex()
                .pt_2()
                .child(
                    div()
                        .pb_2()
                        .child(Label::new("Recent runs").weight(gpui::FontWeight::SEMIBOLD)),
                )
                .children(rows)
                .into_any_element(),
        )
    }

    fn render_overview(&self, cx: &Context<Self>) -> AnyElement {
        let tasks = self.tasks.read(cx);
        let other = tasks.this_pc(cx).other().lowercase();
        let explanation = if !tasks.has_other_pc(cx) {
            "An agent does these at a set time, while Zed is open.".to_string()
        } else if tasks.is_connected(cx) {
            "The same list on your laptop and desktop.".to_string()
        } else {
            format!("The {other} is off. Changes you make here reach it when it is back.")
        };
        let missed = tasks.missed(cx);
        let listed = tasks.store().listed_tasks();
        v_flex()
            .gap_4()
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(
                        v_flex()
                            .gap_1()
                            .child(Headline::new("Scheduled tasks").size(HeadlineSize::Large))
                            .child(Label::new(explanation).color(Color::Muted)),
                    )
                    .child(
                        main_button("new-task", "New task").on_click(
                            cx.listener(|this, _, window, cx| this.edit(None, window, cx)),
                        ),
                    ),
            )
            .children(self.problem.clone().map(|problem| {
                Callout::new()
                    .severity(Severity::Warning)
                    .icon(IconName::Warning)
                    .title(problem)
            }))
            .children(
                missed
                    .iter()
                    .filter(|missed| !missed.is_waiting)
                    .enumerate()
                    .map(|(index, missed)| self.render_missed(index, missed, cx)),
            )
            .when(listed.is_empty(), |this| {
                this.child(card(cx).child(Label::new("No tasks yet")).child(note(
                    "For example a summary each morning of what changed in your projects.",
                )))
            })
            .children(listed.iter().enumerate().map(|(index, task)| {
                let missed = missed.iter().find(|missed| missed.task.id == task.id);
                self.render_task(index, task, missed, cx)
            }))
            .children(self.render_runs(cx))
            .into_any_element()
    }
}

impl Render for ScheduledTasksPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match &self.form {
            Some((form, _)) => form.clone().into_any_element(),
            None => self.render_overview(cx),
        };
        div()
            .id("scheduled-tasks")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(52.))
                    .mx_auto()
                    .px_6()
                    .py_8()
                    .gap_6()
                    .child(content),
            )
    }
}
