//! The tasks of a project, at the right of its coordinator and their chats.

use std::collections::BTreeSet;

use gpui::{App, ClickEvent, FontWeight, SharedString, Window, prelude::*};
use orchestrator::{Group, TaskId};
use ui::{Tooltip, prelude::*};

use crate::{
    frame::Frame,
    manager::{Orchestrator, Shown, now},
    parts::{note, side_button, spinner, working_color},
    words,
};

const GROUPS: [Group; 5] = [
    Group::NeedsInput,
    Group::Review,
    Group::Working,
    Group::Waiting,
    Group::Done,
];

fn label(group: Group) -> &'static str {
    match group {
        Group::NeedsInput => "Needs your input",
        Group::Review => "Ready for review",
        Group::Working => "Working",
        Group::Waiting => "Waiting",
        Group::Done => "Done",
    }
}

fn color(group: Group, cx: &App) -> Color {
    match group {
        Group::NeedsInput => Color::Warning,
        Group::Review => Color::Accent,
        Group::Working => working_color(cx),
        Group::Waiting => Color::Default,
        Group::Done => Color::Success,
    }
}

fn icon(group: Group, cx: &App) -> gpui::AnyElement {
    let name = match group {
        Group::NeedsInput => IconName::CircleHelp,
        Group::Review => IconName::Eye,
        Group::Working => return spinner(cx),
        Group::Waiting => IconName::Clock,
        Group::Done => IconName::Check,
    };
    let color = match group {
        Group::Waiting => Color::Muted,
        group => color(group, cx),
    };
    Icon::new(name)
        .size(IconSize::Small)
        .color(color)
        .into_any_element()
}

pub(crate) fn render(
    orchestrator: &Orchestrator,
    project: &str,
    open_task: Option<TaskId>,
    closed: &BTreeSet<Group>,
    cx: &Context<Frame>,
) -> Div {
    let colors = cx.theme().colors();
    let now = now();
    let tasks = orchestrator.tasks(project, cx);
    let local_model = orchestrator.local_model_name(cx);
    let older = orchestrator.older_tasks(project);
    let groups = GROUPS.into_iter().filter_map(|group| {
        let mut tasks: Vec<&Shown> = tasks
            .iter()
            .filter(|shown| words::group(shown) == group)
            .collect();
        if group == Group::Done {
            tasks.sort_by_key(|shown| -shown.row.task.changed);
        }
        let count = tasks.len() + if group == Group::Done { older } else { 0 };
        if count == 0 && group != Group::Done {
            return None;
        }
        let is_closed = closed.contains(&group);
        let header = h_flex()
            .id(label(group))
            .px_1()
            .gap_1p5()
            .cursor_pointer()
            .child(
                Icon::new(if is_closed {
                    IconName::ChevronRight
                } else {
                    IconName::ChevronDown
                })
                .size(IconSize::XSmall)
                .color(Color::Muted),
            )
            .child(
                Label::new(label(group))
                    .size(LabelSize::Small)
                    .weight(FontWeight::SEMIBOLD)
                    .color(color(group, cx)),
            )
            .child(note(count.to_string()))
            .on_click(cx.listener(move |frame, _, _, cx| frame.toggle_group(group, cx)));
        let rows = tasks
            .into_iter()
            .filter(|_| !is_closed)
            .map(|shown| row(shown, group, open_task, local_model.as_deref(), now, cx))
            .collect::<Vec<_>>();
        let more = (older > 0 && group == Group::Done && !is_closed).then(|| {
            div()
                .pl_7()
                .child(note(format!("{older} older on the other PC")))
        });
        Some(v_flex().gap_1().child(header).children(rows).children(more))
    });
    v_flex()
        .flex_none()
        .w(px(328.))
        .h_full()
        .border_l_1()
        .border_color(colors.border)
        .child(
            h_flex()
                .flex_none()
                .h(px(44.))
                .pl_5()
                .pr_4()
                .justify_between()
                .border_b_1()
                .border_color(colors.border)
                .child(Label::new("Tasks"))
                .child(
                    side_button("new-task", "New task").on_click(
                        cx.listener(|frame, _, window, cx| frame.open_new_task(window, cx)),
                    ),
                ),
        )
        .child(
            v_flex()
                .id("task-list")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px_3()
                .py_4()
                .gap_3()
                .children(groups.collect::<Vec<_>>()),
        )
        .child(limits(orchestrator, cx))
}

fn row(
    shown: &Shown,
    group: Group,
    open_task: Option<TaskId>,
    local_model: Option<&str>,
    now: i64,
    cx: &Context<Frame>,
) -> impl IntoElement + use<> {
    let task = &shown.row.task;
    let id = task.id;
    let title = SharedString::from(task.title.clone());
    let state = words::line(shown, local_model, now);
    let model = task
        .model
        .as_ref()
        .map(|model| model.name.clone())
        .unwrap_or_default();
    let colors = cx.theme().colors();
    h_flex()
        .id(SharedString::from(format!("task-{id}")))
        .items_start()
        .px_1()
        .py_1()
        .gap_2()
        .rounded_md()
        .cursor_pointer()
        .hover(|this| this.bg(colors.element_hover))
        .when(open_task == Some(id), |this| {
            this.bg(colors.element_selected)
        })
        .child(div().pt_1().child(icon(group, cx)))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(Label::new(title.clone()).truncate())
                .child(
                    h_flex()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .child(note(state.clone()).truncate()),
                        )
                        .child(note(model).truncate()),
                ),
        )
        .tooltip(move |_, cx| Tooltip::with_meta(title.clone(), None, state.clone(), cx))
        .on_click(
            cx.listener(move |frame, _: &ClickEvent, window: &mut Window, cx| {
                frame.open_task(id, window, cx);
            }),
        )
}

fn limits(orchestrator: &Orchestrator, cx: &App) -> Div {
    let colors = cx.theme().colors();
    let slots = orchestrator.local_slots(cx);
    let is_off = my_pcs_ui::is_laptop_model_off(cx);
    let text = if is_off {
        format!("{} off", my_pcs_ui::model_pc(cx).label())
    } else if slots.waiting > 0 {
        format!(
            "{} of {} in use, {} waiting",
            slots.used, slots.total, slots.waiting
        )
    } else {
        format!("{} of {} in use", slots.used, slots.total)
    };
    let slot = |index: u32| {
        let color = if index < slots.used && !is_off {
            working_color(cx).color(cx)
        } else {
            colors.border
        };
        div().flex_1().h_1().rounded_full().bg(color)
    };
    let (plans, _) = orchestrator.plans();
    let left: Vec<String> = [("Claude", plans.claude), ("ChatGPT", plans.chatgpt)]
        .into_iter()
        .filter_map(|(name, plan)| Some(format!("{name} {:.0}%", plan?.weekly.left?)))
        .collect();
    v_flex()
        .flex_none()
        .px_5()
        .py_3()
        .gap_2()
        .border_t_1()
        .border_color(colors.border)
        .child(
            h_flex()
                .justify_between()
                .child(Label::new("Local slots").size(LabelSize::Small))
                .child(note(text)),
        )
        .child(h_flex().gap_1().children((0..slots.total).map(slot)))
        .child(
            h_flex()
                .justify_between()
                .child(Label::new("Weekly limit left").size(LabelSize::Small))
                .child(note(if left.is_empty() {
                    "Not available yet".to_string()
                } else {
                    left.join(", ")
                })),
        )
}
