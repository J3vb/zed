use gpui::{AnyElement, App, prelude::*};
use ui::{
    Callout, Checkbox, Severity, ToggleButtonGroup, ToggleButtonGroupStyle, ToggleButtonSimple,
    ToggleState, prelude::*,
};

use crate::{
    Pc, names,
    parts::{buttons, card, field, line, main_button, note, side_button, text_area, working_color},
    preview,
};

const TASK: &str = "Morning summary";

pub(crate) fn page(cx: &App) -> AnyElement {
    let page = preview(cx).map_or("", |preview| preview.page.as_str());
    let content = if page == "scheduled_edit" {
        edit(cx)
    } else {
        overview(page, cx)
    };
    div()
        .id("scheduled-tasks")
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
        .into_any_element()
}

fn overview(page: &str, cx: &App) -> Div {
    let laptop_off = page == "scheduled_off";
    let working = page == "scheduled_working";
    let projects = format!("Projects: zed, {}. Read only.", names::CHAT_PROJECT);

    let (state, state_color, third_line, third_color, actions) = if laptop_off {
        (
            "Needs your input",
            Color::Warning,
            "Should have run today at 08:00",
            Color::Warning,
            vec![side_button("edit-summary", "Edit")],
        )
    } else if working {
        (
            "Working",
            working_color(cx),
            "Started at 08:14, when the laptop came back. One run for 23 to 29 December.",
            Color::Default,
            vec![
                side_button("open-summary", "Open chat"),
                side_button("stop-summary", "Stop"),
            ],
        )
    } else {
        (
            "Done",
            Color::Success,
            "Next run: tomorrow at 08:00",
            Color::Muted,
            vec![
                side_button("open-summary", "Open last summary"),
                side_button("run-summary", "Run now"),
                side_button("edit-summary", "Edit"),
            ],
        )
    };
    let task = |title: &'static str,
                state: &'static str,
                state_color: Color,
                when: &'static str,
                projects: String,
                third_line: &'static str,
                third_color: Color,
                actions: Vec<Button>| {
        card(cx)
            .child(
                v_flex()
                    .gap_1()
                    .child(
                        h_flex()
                            .justify_between()
                            .child(Label::new(title).weight(gpui::FontWeight::SEMIBOLD))
                            .child(Label::new(state).size(LabelSize::Small).color(state_color)),
                    )
                    .child(Label::new(when))
                    .child(note(projects))
                    .child(
                        Label::new(third_line)
                            .size(LabelSize::Small)
                            .color(third_color),
                    ),
            )
            .child(buttons(actions))
    };

    let missed = laptop_off.then(|| {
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
                            .child(
                                Label::new("Morning summary did not run. The laptop is off.")
                                    .weight(gpui::FontWeight::SEMIBOLD),
                            )
                            .child(Label::new(
                                "It runs once when the laptop is back. Qwen is not available \
                                 until then.",
                            ))
                            .child(Label::new(
                                "Or run it on this PC now, with your ChatGPT subscription.",
                            )),
                    ),
            )
            .child(
                buttons([
                    side_button("wait-for-laptop", "Wait for the laptop"),
                    main_button("run-here", "Run here with GPT Luna"),
                ])
                .pl_7(),
            )
    });

    let mut runs = vec![("23 Dec, 08:00", "Done"), ("22 Dec, 08:00", "Done")];
    if !laptop_off && !working {
        runs.insert(
            0,
            (
                "Today, 08:14",
                "Done. Covers 23 to 29 December, the laptop was off.",
            ),
        );
    }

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
                        .child(
                            Label::new(if laptop_off {
                                "The laptop is off. Changes you make here reach it when it is back."
                            } else {
                                "The same list on your laptop and desktop."
                            })
                            .color(Color::Muted),
                        ),
                )
                .child(main_button("new-task", "New task")),
        )
        .children(missed)
        .child(task(
            TASK,
            state,
            state_color,
            "Every day at 08:00, on the laptop, with Qwen4-35B-A3B",
            projects,
            third_line,
            third_color,
            actions,
        ))
        .child(task(
            "Weekly open points",
            "Waiting",
            Color::Muted,
            "Every Monday at 09:00, on the desktop, with GPT Luna",
            format!("Projects: {}. Read only.", names::CHAT_PROJECT),
            "Next run: Monday 4 January at 09:00",
            Color::Muted,
            vec![
                side_button("run-weekly", "Run now"),
                side_button("edit-weekly", "Edit"),
            ],
        ))
        .child(
            v_flex()
                .pt_2()
                .child(
                    div()
                        .pb_2()
                        .child(Label::new("Recent runs").weight(gpui::FontWeight::SEMIBOLD)),
                )
                .children(runs.into_iter().enumerate().map(|(index, (time, result))| {
                    v_flex().child(line(cx)).child(
                        h_flex()
                            .py_1p5()
                            .gap_4()
                            .child(div().w(rems(8.)).child(Label::new(time)))
                            .child(
                                div()
                                    .w(rems(5.))
                                    .child(Label::new("Laptop").color(Color::Muted)),
                            )
                            .child(div().flex_1().min_w_0().child(Label::new(result)))
                            .child(
                                Button::new(("open-run", index), "Open chat").color(Color::Accent),
                            ),
                    )
                })),
        )
}

fn edit(cx: &App) -> Div {
    let section = |label: &'static str, content: AnyElement| {
        v_flex()
            .gap_1p5()
            .child(Label::new(label).weight(gpui::FontWeight::SEMIBOLD))
            .child(content)
    };
    let pair = |id: &'static str, choices: [&'static str; 2], explanation: &'static str| {
        v_flex()
            .gap_1p5()
            .child(
                h_flex().child(
                    ToggleButtonGroup::single_row(
                        id,
                        choices.map(|label| ToggleButtonSimple::new(label, |_, _, _| {})),
                    )
                    .selected_index(0)
                    .style(ToggleButtonGroupStyle::Outlined)
                    .auto_width(),
                ),
            )
            .child(note(explanation))
            .into_any_element()
    };
    let projects = [
        ("zed", true),
        (names::CHAT_PROJECT, true),
        (names::GAME_PROJECT, false),
        (names::APP_PROJECT, false),
    ];
    v_flex()
        .gap_4()
        .child(Headline::new("Edit task").size(HeadlineSize::Large))
        .child(section("Name", field(TASK, cx).into_any_element()))
        .child(section(
            "What should the agent do?",
            text_area(
                "Vat kort samen wat er sinds de vorige keer is veranderd. \
                 Noem per project wat klaar is en wat nog open staat.",
                cx,
            )
            .into_any_element(),
        ))
        .child(section(
            "Projects",
            h_flex()
                .gap_5()
                .children(projects.map(|(name, selected)| {
                    Checkbox::new(name, ToggleState::from(selected)).label(name)
                }))
                .into_any_element(),
        ))
        .child(
            h_flex()
                .gap_8()
                .items_start()
                .child(section(
                    "Repeat",
                    ToggleButtonGroup::single_row(
                        "repeat",
                        ["Every day", "Weekdays", "Once a week"]
                            .map(|label| ToggleButtonSimple::new(label, |_, _, _| {})),
                    )
                    .selected_index(0)
                    .style(ToggleButtonGroupStyle::Outlined)
                    .auto_width()
                    .into_any_element(),
                ))
                .child(section(
                    "Time",
                    div()
                        .w(rems(6.))
                        .child(field("08:00", cx))
                        .into_any_element(),
                )),
        )
        .child(section(
            "Runs on",
            pair(
                "runs-on-pc",
                ["Laptop", "Desktop"],
                "Runs even when the desktop is off. The laptop must be awake with Zed open.",
            ),
        ))
        .child(section(
            "Model",
            pair(
                "task-model",
                ["Qwen4-35B-A3B", "GPT Luna"],
                "Runs on the laptop. Uses no subscription.",
            ),
        ))
        .child(section(
            "If that PC is off",
            pair(
                "missed",
                ["Run once when it is back", "Skip it"],
                "One run for everything you missed, up to 7 days back.",
            ),
        ))
        .child(section(
            "New commits",
            pair(
                "fetch",
                ["Get before each run", "Do not get"],
                "Runs git fetch. Your files do not change.",
            ),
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
        .child(buttons([
            main_button("save-task", "Save"),
            side_button("cancel-task", "Cancel"),
        ]))
}

/// The second line of the task's chat in the thread list.
pub(crate) fn thread_line(title: &str, cx: &App) -> Option<(&'static str, Color)> {
    if title != TASK {
        return None;
    }
    Some(match preview(cx)?.page.as_str() {
        "scheduled_working" => ("Laptop, working", working_color(cx)),
        _ => ("Laptop, 5m", Color::Muted),
    })
}

pub(crate) fn is_hidden(title: &str, cx: &App) -> bool {
    title == TASK && preview(cx).is_some_and(|preview| preview.page == "scheduled_off")
}

pub(crate) fn thread_icon(title: &str) -> Option<IconName> {
    (title == TASK).then_some(IconName::Clock)
}

pub(crate) fn is_open_chat(cx: &App) -> bool {
    preview(cx).is_some_and(|preview| preview.chat == "scheduled")
}

pub(crate) fn chat_step(cx: &App) -> AnyElement {
    v_flex()
        .px_5()
        .py_2()
        .gap_2()
        .child(note("Scheduled task. Ran on the laptop, today at 08:14."))
        .child(card(cx).p_3().child(Label::new(
            "One summary for 23 to 29 December. The laptop was off.",
        )))
        .into_any_element()
}

pub(crate) fn chat_banner(cx: &App) -> AnyElement {
    let on_desktop = preview(cx).is_some_and(|preview| preview.pc == Pc::Desktop);
    Callout::new()
        .severity(Severity::Warning)
        .icon(IconName::Warning)
        .title("Not included: 3 files in zed on the desktop that are not in Git yet.")
        .when(on_desktop, |this| {
            this.actions_slot(side_button("show-files", "Show files"))
        })
        .into_any_element()
}

/// In place of the profile picker, because a scheduled task cannot change files.
pub fn read_only_button(cx: &App) -> Option<AnyElement> {
    is_open_chat(cx).then(|| {
        Button::new("read-only", "Read only")
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .start_icon(
                Icon::new(IconName::Lock)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .into_any_element()
    })
}
