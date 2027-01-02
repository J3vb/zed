//! What a task asks, and the buttons to answer it. Shown above the message field
//! of a chat, and below the changes of a task.

use std::rc::Rc;

use acp_thread::AcpThread;
use gpui::{AnyElement, App, Entity, FontWeight, SharedString, Window, prelude::*};
use orchestrator::{Problem, State, TaskId, WaitingFor};
use ui::prelude::*;

use crate::{
    board::Act,
    chat::Answer,
    frame::{Frame, Page, page_of_chat},
    manager::{Orchestrator, Shown, now},
    models,
    parts::{inset, main_button, note, red_button, side_button},
    words,
};

type Click = Rc<dyn Fn(&mut Frame, &mut Window, &mut Context<Frame>)>;

/// Runs with the view that stands around the chat of this window.
fn on_click(
    click: impl Fn(&mut Frame, &mut Window, &mut Context<Frame>) + 'static,
) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    let click: Click = Rc::new(click);
    move |_, window, cx| {
        if let Some(frame) = Frame::of_window(window, cx) {
            frame.update(cx, |frame, cx| click(frame, window, cx));
        }
    }
}

fn does(id: TaskId, act: Act) -> impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static {
    on_click(move |frame, window, cx| frame.act(id, act.clone(), window, cx))
}

fn bar(
    icon: IconName,
    color: Color,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    actions: Vec<Button>,
    cx: &App,
) -> AnyElement {
    h_flex()
        .flex_none()
        .w_full()
        .px_4()
        .py_3()
        .gap_3()
        .border_t_1()
        .border_color(cx.theme().colors().border)
        .when(color == Color::Warning, |this| {
            this.bg(cx.theme().status().warning_background.opacity(0.2))
        })
        .child(Icon::new(icon).size(IconSize::Small).color(color))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title))
                .child(note(description)),
        )
        .child(h_flex().flex_none().gap_2().children(actions))
        .into_any_element()
}

fn question(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
    command: Option<String>,
    actions: Vec<Button>,
    cx: &App,
) -> AnyElement {
    let card = v_flex()
        .w_full()
        .p_3()
        .gap_3()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().status().warning_border)
        .child(
            h_flex()
                .items_start()
                .gap_2()
                .child(
                    div().pt_0p5().child(
                        Icon::new(IconName::CircleHelp)
                            .size(IconSize::Small)
                            .color(Color::Warning),
                    ),
                )
                .child(
                    v_flex()
                        .child(Label::new(title).weight(FontWeight::SEMIBOLD))
                        .child(note(description)),
                ),
        )
        .children(
            command
                .filter(|command| !command.is_empty())
                .map(|command| {
                    inset(cx)
                        .id("question-command")
                        .max_h(rems(8.))
                        .overflow_y_scroll()
                        .child(Label::new(command).buffer_font(cx))
                }),
        )
        .child(h_flex().gap_2().justify_end().children(actions));
    div().w_full().px_4().pb_3().child(card).into_any_element()
}

/// The bar of one task, or nothing when it needs nothing.
pub(crate) fn for_task(frame: &Frame, shown: &Shown, cx: &App) -> Option<AnyElement> {
    // The person is writing what should change.
    if frame.is_asking(shown.row.task.id) {
        return None;
    }
    bar_of_task(shown, cx)
}

fn bar_of_task(shown: &Shown, cx: &App) -> Option<AnyElement> {
    let task = &shown.row.task;
    let id = task.id;
    let pc = shown.pc.lowercase();
    if shown.off_since.is_some() {
        return None;
    }
    let discard = || {
        let shown = shown.clone();
        red_button("discard", "Discard").on_click(on_click(move |frame, window, cx| {
            frame.discard(&shown, window, cx)
        }))
    };
    let view_changes = || {
        side_button("view-changes", "View changes")
            .on_click(on_click(move |frame, _, cx| frame.show_changes(id, cx)))
    };
    let go_on =
        |label: &'static str| main_button("continue", label).on_click(does(id, Act::Continue));
    let has_files = !task.files.is_empty();
    let kept = if has_files {
        format!(
            "{} changed so far. The changes are kept.",
            words::files(task.files.len())
        )
    } else {
        "No files changed so far.".to_string()
    };
    match &task.state {
        State::NeedsInput(problem) => match problem {
            Problem::Stopped { by, at } => {
                let mut actions = vec![discard()];
                if has_files {
                    actions.push(view_changes());
                }
                actions.push(go_on("Continue"));
                Some(bar(
                    IconName::Stop,
                    Color::Muted,
                    format!(
                        "You stopped this task on the {by} at {}",
                        words::clock(*at, now())
                    ),
                    kept,
                    actions,
                    cx,
                ))
            }
            Problem::Failed(reason) => {
                let mut actions = vec![discard()];
                if has_files {
                    actions.push(view_changes());
                }
                actions.push(go_on("Try again"));
                Some(bar(
                    IconName::Warning,
                    Color::Warning,
                    "This task did not work",
                    reason.clone(),
                    actions,
                    cx,
                ))
            }
            Problem::SignIn(agent) => {
                let agent = words::agent_name(agent);
                Some(bar(
                    IconName::Warning,
                    Color::Warning,
                    format!("Sign in to {agent} on the {pc} first"),
                    format!("Start a chat with {agent} there and sign in. Then try again here."),
                    vec![discard(), go_on("Try again")],
                    cx,
                ))
            }
            Problem::CheckFailed => {
                let tries = task.check.as_ref().map_or(0, |check| check.tried);
                let title = match tries {
                    0 => "The check fails".to_string(),
                    1 => "The check still fails after 1 try".to_string(),
                    tries => format!("The check still fails after {tries} tries"),
                };
                let mut actions = vec![discard()];
                if has_files {
                    actions.push(
                        side_button("review-anyway", "Review anyway")
                            .on_click(does(id, Act::ReviewAnyway)),
                    );
                }
                actions.push(go_on("Try again"));
                Some(bar(
                    IconName::Warning,
                    Color::Warning,
                    title,
                    format!(
                        "{} changed on the {pc}. The changes are kept.",
                        words::files(task.files.len())
                    ),
                    actions,
                    cx,
                ))
            }
            Problem::UseModel(_) | Problem::Interrupted { .. } => question_of_task(shown, cx),
            // The question is in the chat of the task itself.
            Problem::Permission(_) | Problem::Question(_) => None,
        },
        State::Review { conflicts } if !conflicts.is_empty() => {
            let into = words::target(shown);
            let files = match conflicts.as_slice() {
                [file] => format!("{file} was"),
                files => format!("{} were", files.join(", ")),
            };
            Some(bar(
                IconName::Warning,
                Color::Warning,
                format!("This does not fit on {into} anymore"),
                format!("{files} changed in {into} after this task started."),
                vec![
                    discard(),
                    main_button("fix", "Let the task fix it").on_click(does(id, Act::FixConflicts)),
                ],
                cx,
            ))
        }
        State::Review { .. } => Some(bar(
            IconName::Eye,
            Color::Accent,
            format!(
                "Approve merges this into {} on the {pc}",
                words::target(shown)
            ),
            "Nothing is pushed to GitHub.",
            vec![
                discard(),
                side_button("ask-for-changes", "Ask for changes").on_click(on_click(
                    move |frame, window, cx| frame.ask_for_changes(id, window, cx),
                )),
                main_button("approve", "Approve").on_click(does(id, Act::Approve)),
            ],
            cx,
        )),
        State::Waiting => needs_other_model(std::slice::from_ref(shown), cx),
        _ => None,
    }
}

/// A question of a task that can also be answered in the chat of the coordinator.
fn question_of_task(shown: &Shown, cx: &App) -> Option<AnyElement> {
    let task = &shown.row.task;
    let id = task.id;
    if shown.off_since.is_some() {
        return None;
    }
    let State::NeedsInput(problem) = &task.state else {
        return None;
    };
    match problem {
        Problem::Permission(_) => {
            let asked = shown.row.question.as_ref()?;
            let answer = |answer| does(id, Act::Answer(answer, asked.clone()));
            let mut actions = vec![side_button("deny", "Deny").on_click(answer(Answer::Deny))];
            if asked.can_allow_always {
                actions.push(
                    side_button("always-allow", "Always allow")
                        .on_click(answer(Answer::AlwaysAllow)),
                );
            }
            actions
                .push(main_button("allow-once", "Allow once").on_click(answer(Answer::AllowOnce)));
            Some(question(
                asked.title.clone(),
                format!(
                    "{}. On the {}, in this task's own worktree",
                    task.title,
                    shown.pc.lowercase()
                ),
                Some(asked.details.clone()),
                actions,
                cx,
            ))
        }
        Problem::Interrupted { command } => Some(question(
            "Run this command again?",
            format!(
                "The {} went off while it ran, so Zed does not know if it finished.",
                shown.pc.lowercase()
            ),
            Some(command.clone()),
            vec![
                side_button("stop-task", "Stop task").on_click(does(id, Act::Stop)),
                side_button("skip", "Skip it").on_click(does(id, Act::RunAgain(false))),
                main_button("run-again", "Run again").on_click(does(id, Act::RunAgain(true))),
            ],
            cx,
        )),
        Problem::UseModel(model) => {
            let mut actions =
                vec![side_button("stop-task", "Stop task").on_click(does(id, Act::Stop))];
            let local = Orchestrator::global(cx)
                .and_then(|orchestrator| orchestrator.read(cx).local_model(cx));
            if let Some(local) = local {
                actions.push(
                    side_button("use-local", format!("Use {}", local.name))
                        .on_click(does(id, Act::UseModel(local))),
                );
            }
            actions.push(
                main_button("use-model", format!("Use {}", model.name))
                    .on_click(does(id, Act::UseModel(model.clone()))),
            );
            let cost = if model.model.is_none() {
                format!("This uses your {} subscription.", model.name)
            } else {
                "It is not a local model, so it can cost money.".to_string()
            };
            Some(question(
                format!("Can I use {} for this task?", model.name),
                format!("{}. {cost}", task.title),
                None,
                actions,
                cx,
            ))
        }
        _ => None,
    }
}

/// While the PC with the local model is off, tasks here can use another model.
fn needs_other_model(tasks: &[Shown], cx: &App) -> Option<AnyElement> {
    let orchestrator = Orchestrator::global(cx)?;
    let orchestrator = orchestrator.read(cx);
    if !my_pcs_ui::is_laptop_model_off(cx) {
        return None;
    }
    let waiting: Vec<&Shown> = tasks
        .iter()
        .filter(|shown| {
            shown.off_since.is_none()
                && shown.row.waiting_for == Some(WaitingFor::LocalModel)
                && !orchestrator.waits_for_laptop(shown.row.task.id)
        })
        .collect();
    let first = waiting.first()?;
    let local = orchestrator
        .local_model_name(cx)
        .unwrap_or_else(|| "The local model".into());
    let other = my_pcs_ui::other_model(cx)?;
    let model = models::zed_model(&other.model);
    let pc = my_pcs_ui::model_pc(cx).lowercase();
    // The chat itself can have a bar about its own model right above this one.
    let title = match waiting.len() {
        1 => format!(
            "{} waits for {local}. The {pc} is off.",
            first.row.task.title
        ),
        count => format!("{count} tasks wait for {local}. The {pc} is off."),
    };
    let with = match other.subscription {
        Some(name) => format!("Go on with your {name} subscription?"),
        None => format!("Go on with {}? It can cost money.", model.name),
    };
    let ids: Vec<TaskId> = waiting.iter().map(|shown| shown.row.task.id).collect();
    Some(bar(
        IconName::Warning,
        Color::Warning,
        title,
        with,
        vec![
            side_button("wait-for-pc", format!("Wait for the {pc}")).on_click(on_click({
                let ids = ids.clone();
                move |frame, _, cx| frame.wait_for_laptop(&ids, cx)
            })),
            main_button("use-other", format!("Use {}", model.name)).on_click(on_click(
                move |frame, window, cx| {
                    for id in &ids {
                        frame.act(*id, Act::UseModel(model.clone()), window, cx);
                    }
                },
            )),
        ],
        cx,
    ))
}

fn to_push(orchestrator: &Orchestrator, project: &str, cx: &App) -> Option<AnyElement> {
    let (pc, to_push) = orchestrator.to_push(project, cx).into_iter().next()?;
    let title = match to_push.changes {
        1 => format!("1 change on the {} is not on GitHub yet", pc.lowercase()),
        changes => format!(
            "{changes} changes on the {} are not on GitHub yet",
            pc.lowercase()
        ),
    };
    let text = if pc == orchestrator.this_pc(cx) {
        "Push it, then you can pull it on the other PC."
    } else {
        "Push it, then you can pull it on this PC."
    };
    let push = |is_wanted: bool| {
        let project = project.to_string();
        on_click(move |frame: &mut Frame, window, cx| {
            frame.push(&project, pc, is_wanted, window, cx)
        })
    };
    Some(bar(
        IconName::GitBranch,
        Color::Accent,
        title,
        text,
        vec![
            side_button("not-now", "Not now").on_click(push(false)),
            main_button("push", "Push").on_click(push(true)),
        ],
        cx,
    ))
}

/// Above the message field of a chat.
pub(crate) fn banner(thread: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let orchestrator = Orchestrator::global(cx)?;
    let orchestrator = orchestrator.read(cx);
    let page = {
        let thread = thread.read(cx);
        page_of_chat(
            orchestrator,
            thread.connection().agent_id().as_ref(),
            thread.session_id().0.as_ref(),
        )?
    };
    match page {
        Page::Task(id) => bar_of_task(&orchestrator.task(id, cx)?, cx),
        Page::Coordinator { project } => {
            let tasks = orchestrator.tasks(&project, cx);
            let parts: Vec<AnyElement> = tasks
                .iter()
                .find_map(|shown| question_of_task(shown, cx))
                .into_iter()
                .chain(needs_other_model(&tasks, cx))
                .chain(to_push(orchestrator, &project, cx))
                .collect();
            (!parts.is_empty()).then(|| v_flex().w_full().children(parts).into_any_element())
        }
    }
}
