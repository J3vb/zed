use gpui::{AnyElement, App, FontWeight, ScrollHandle, Window, prelude::*};
use ui::{
    CommonAnimationExt, ContextMenu, PopoverMenu, ProgressBar, TintColor, ToggleButtonGroup,
    ToggleButtonGroupStyle, ToggleButtonSimple, Tooltip, prelude::*,
};

use crate::{
    Connection, chat,
    parts::{
        inset, line, main_button, note, picker, side_button, text_area, wide_picker, working_color,
    },
    preview, voice,
};

pub const COORDINATOR_SETTINGS_PATH: &str = "coordinator";

const QWEN: &str = "Qwen4 35B";

#[derive(Clone, Copy, PartialEq)]
enum Group {
    NeedsInput,
    Review,
    Working,
    Waiting,
}

type Task = (&'static str, &'static str, &'static str);

const RUN_TESTS: Task = ("Run search tests", "Laptop, wants to run the tests", QWEN);
const README: Task = ("Update README", "Desktop, 1 file changed", QWEN);
const DUPLICATES: Task = ("Find duplicate books", "Desktop, writing code, 2m", QWEN);
const AUTHOR: Task = ("Add author filter", "Desktop, writing code, 4m", "ChatGPT");
const IMPORT: &str = "Check the import";
const SPEED: &str = "Speed up search index";
const COVERS: &str = "Load book covers";

fn tasks(page: &str) -> (Vec<(Group, Vec<Task>)>, usize) {
    let speed = (
        SPEED,
        match page {
            "conflict" => "Laptop, does not fit on dev",
            "laptop_off" => "Laptop off, approve later",
            _ => "Laptop, 4 files changed",
        },
        "Claude",
    );
    let covers_working = (COVERS, "Laptop, reading files, now", QWEN);
    match page {
        "laptop_off" => (
            vec![
                (Group::Review, vec![speed, README]),
                (
                    Group::Working,
                    vec![(AUTHOR.0, "Desktop, writing code, 9m", AUTHOR.2)],
                ),
                (
                    Group::Waiting,
                    vec![
                        (RUN_TESTS.0, "Laptop off since 14:32", QWEN),
                        (IMPORT, "Laptop off since 14:32", QWEN),
                        (COVERS, "Laptop off since 14:32", QWEN),
                        (DUPLICATES.0, "Desktop, waiting for Qwen", QWEN),
                    ],
                ),
            ],
            4,
        ),
        "laptop_back" => (
            vec![
                (
                    Group::NeedsInput,
                    vec![(IMPORT, "Laptop, run the command again?", QWEN), RUN_TESTS],
                ),
                (Group::Review, vec![speed, README]),
                (Group::Working, vec![DUPLICATES, AUTHOR, covers_working]),
            ],
            4,
        ),
        "stopped" => (
            vec![
                (
                    Group::NeedsInput,
                    vec![
                        RUN_TESTS,
                        (IMPORT, "Laptop, stopped, 2 files changed", QWEN),
                    ],
                ),
                (Group::Review, vec![speed, README]),
                (Group::Working, vec![DUPLICATES, AUTHOR, covers_working]),
            ],
            4,
        ),
        _ => {
            let import = if page == "follow" {
                "Laptop, running tests, 6m"
            } else {
                "Laptop, reading files, 6m"
            };
            let (review, done) = if page == "approved" {
                (vec![README], 5)
            } else {
                (vec![speed, README], 4)
            };
            (
                vec![
                    (Group::NeedsInput, vec![RUN_TESTS]),
                    (Group::Review, review),
                    (
                        Group::Working,
                        vec![(IMPORT, import, QWEN), DUPLICATES, AUTHOR],
                    ),
                    (
                        Group::Waiting,
                        vec![(COVERS, "Laptop, waiting for a local slot", QWEN)],
                    ),
                ],
                done,
            )
        }
    }
}

fn open_task(page: &str) -> Option<&'static str> {
    match page {
        "follow" | "stopped" => Some(IMPORT),
        "permission" => Some(RUN_TESTS.0),
        "review" | "ask_changes" | "conflict" => Some(SPEED),
        _ => None,
    }
}

pub(crate) fn project_page(cx: &App) -> AnyElement {
    let page = preview(cx).map_or("", |preview| preview.page.as_str());
    let task = open_task(page);
    let reviewing = task == Some(SPEED);
    let colors = cx.theme().colors();
    h_flex()
        .size_full()
        .items_start()
        .bg(colors.panel_background)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .child(header(page, task, cx))
                .child(if reviewing {
                    review(page, cx)
                } else {
                    v_flex()
                        .flex_1()
                        .min_h_0()
                        .px_8()
                        .py_4()
                        .gap_4()
                        .children(messages(page, cx))
                        .into_any_element()
                })
                .children(bar(page, cx))
                .when(!reviewing, |this| this.child(message_box(page, cx))),
        )
        .child(task_panel(page, task, cx))
        .into_any_element()
}

fn header(page: &str, task: Option<&'static str>, cx: &App) -> Div {
    let status = match page {
        "follow" => Some("Working on the laptop, 6m"),
        "stopped" => Some("Stopped"),
        _ => None,
    };
    let title = match task {
        None => h_flex().child(Label::new("Coordinator")),
        Some(task) => h_flex()
            .gap_1p5()
            .child(
                IconButton::new("back", IconName::ArrowLeft)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted),
            )
            .child(Label::new("Bookshelf").color(Color::Muted))
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .child(Label::new(task)),
    };
    h_flex()
        .flex_none()
        .h(px(44.))
        .pl(if task.is_some() { px(24.) } else { px(32.) })
        .pr_4()
        .justify_between()
        .border_b_1()
        .border_color(cx.theme().colors().border)
        .child(title)
        .child(
            h_flex()
                .gap_2()
                .children(status.map(note))
                .when(page == "follow", |this| {
                    this.child(red_button("stop-task", "Stop"))
                })
                .when(task == Some(SPEED), |this| {
                    this.child(
                        ToggleButtonGroup::single_row(
                            "chat-or-changes",
                            ["Chat", "Changes"]
                                .map(|label| ToggleButtonSimple::new(label, |_, _, _| {})),
                        )
                        .selected_index(1)
                        .style(ToggleButtonGroupStyle::Outlined)
                        .auto_width(),
                    )
                }),
        )
}

fn red_button(id: &'static str, label: &'static str) -> Button {
    side_button(id, label).color(Color::Error)
}

fn speaker(name: &'static str, content: impl IntoElement) -> AnyElement {
    v_flex()
        .px_3()
        .gap_1()
        .child(Label::new(name).weight(FontWeight::SEMIBOLD))
        .child(content)
        .into_any_element()
}

fn link(task: &'static str) -> Label {
    Label::new(task).color(Color::Accent).underline()
}

fn step(icon: AnyElement, label: &'static str, code: &'static str, cx: &App) -> AnyElement {
    h_flex()
        .px_3()
        .gap_2()
        .child(icon)
        .child(Label::new(label).color(Color::Muted))
        .child(Label::new(code).color(Color::Muted).buffer_font(cx))
        .into_any_element()
}

fn spinner(cx: &App) -> AnyElement {
    Icon::new(IconName::LoadCircle)
        .size(IconSize::Small)
        .color(working_color(cx))
        .with_rotate_animation(2)
        .into_any_element()
}

fn muted_icon(icon: IconName) -> AnyElement {
    Icon::new(icon)
        .size(IconSize::Small)
        .color(Color::Muted)
        .into_any_element()
}

fn messages(page: &str, cx: &App) -> Vec<AnyElement> {
    if matches!(page, "follow" | "stopped") {
        return vec![
            speaker(
                "Coordinator",
                Label::new("Check why some books are missing after an import."),
            ),
            speaker(
                QWEN,
                Label::new("Rows without an author are skipped. I will keep them and add a test."),
            ),
            step(muted_icon(IconName::File), "Read", "import.rs", cx),
            step(
                muted_icon(IconName::MagnifyingGlass),
                "Searched for",
                "parse_row",
                cx,
            ),
            if page == "follow" {
                step(spinner(cx), "Running", "cargo test -p import", cx)
            } else {
                step(
                    muted_icon(IconName::Stop),
                    "Stopped",
                    "cargo test -p import",
                    cx,
                )
            },
        ];
    }
    if page == "permission" {
        let value = |label: &'static str, icon: IconName, text: &'static str| {
            v_flex().flex_1().gap_1().child(note(label)).child(
                h_flex()
                    .h_8()
                    .gap_2()
                    .child(muted_icon(icon))
                    .child(Label::new(text).buffer_font(cx)),
            )
        };
        let choice = |label: &'static str, text: &'static str| {
            v_flex()
                .flex_1()
                .gap_1()
                .child(note(label))
                .child(wide_picker(text, cx))
        };
        return vec![
            v_flex()
                .px_3()
                .gap_3()
                .child(
                    h_flex()
                        .gap_6()
                        .child(value(
                            "Branch",
                            IconName::GitBranch,
                            "orchestrator/8d217be2",
                        ))
                        .child(value(
                            "Own worktree",
                            IconName::Folder,
                            "worktrees/8d217be2",
                        )),
                )
                .child(
                    h_flex()
                        .gap_6()
                        .child(choice("Model for this task", QWEN))
                        .child(choice("When local slots are full", "Wait")),
                )
                .child(line(cx))
                .into_any_element(),
            speaker(
                "Coordinator",
                Label::new("Run the search tests and report any failures."),
            ),
            speaker(QWEN, Label::new("The worktree is ready.")),
            tests_question(cx),
        ];
    }
    let mut messages = vec![
        div()
            .w_full()
            .px_3()
            .py_3()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().editor_background)
            .child(
                Label::new("Make search faster, check the import and update the README.")
                    .buffer_font(cx),
            )
            .into_any_element(),
        speaker(
            "Coordinator",
            Label::new(
                "I split this into tasks. The heavy work goes to Claude and ChatGPT. Qwen does the rest.",
            ),
        ),
    ];
    let row = || h_flex().flex_wrap().gap_1();
    match page {
        "laptop_off" => messages.push(speaker(
            "Coordinator",
            Label::new(
                "The laptop is off since 14:32. Its 3 unfinished tasks go on when it is back. \
                 Add author filter goes on here with ChatGPT.",
            ),
        )),
        "laptop_back" => messages.extend([
            speaker(
                "Coordinator",
                row()
                    .child(Label::new(
                        "The laptop is back. The other tasks go on by themselves. I have a question about",
                    ))
                    .child(h_flex().child(link(IMPORT)).child(Label::new("."))),
            ),
            question(
                "Run this command again?",
                "The laptop went off while it ran, so Zed does not know if it finished.",
                "cargo test -p import",
                ["Stop task", "Skip it", "Run again"],
                cx,
            ),
        ]),
        "approved" => messages.extend([
            speaker(
                "Coordinator",
                row()
                    .child(link(SPEED))
                    .child(Label::new("is approved and merged into dev on the laptop.")),
            ),
            speaker(
                "Coordinator",
                row()
                    .child(link(RUN_TESTS.0))
                    .child(Label::new("needs your permission.")),
            ),
            tests_question(cx),
        ]),
        _ => messages.extend([
            speaker(
                "Coordinator",
                row()
                    .child(link(SPEED))
                    .child(Label::new("is ready for review."))
                    .child(link(RUN_TESTS.0))
                    .child(Label::new("needs your permission.")),
            ),
            tests_question(cx),
        ]),
    }
    messages
}

fn tests_question(cx: &App) -> AnyElement {
    question(
        "Can I run the tests?",
        "On the laptop, in this task's own worktree",
        "cargo test -p search",
        ["Deny", "Always allow", "Allow once"],
        cx,
    )
}

fn question(
    title: &'static str,
    description: &'static str,
    command: &'static str,
    [first, second, main]: [&'static str; 3],
    cx: &App,
) -> AnyElement {
    v_flex()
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
        .child(inset(cx).child(Label::new(command).buffer_font(cx)))
        .child(
            h_flex()
                .gap_2()
                .justify_end()
                .child(side_button(first, first))
                .child(side_button(second, second))
                .child(main_button(main, main)),
        )
        .into_any_element()
}

fn review(page: &str, cx: &App) -> AnyElement {
    let colors = cx.theme().colors();
    let counts = |added: &'static str, removed: &'static str| {
        h_flex()
            .gap_1()
            .child(
                Label::new(added)
                    .size(LabelSize::Small)
                    .color(Color::Created)
                    .buffer_font(cx),
            )
            .child(
                Label::new(removed)
                    .size(LabelSize::Small)
                    .color(Color::Deleted)
                    .buffer_font(cx),
            )
    };
    let files = [
        ("index.rs", "+9", "-4"),
        ("search.rs", "+12", "-3"),
        ("lib.rs", "+1", "-0"),
        ("index_tests.rs", "+31", "-0"),
    ];
    let index = [
        (
            Some(18),
            Some(18),
            "pub fn search(&self, text: &str) -> Vec<BookId> {",
        ),
        (Some(19), None, "    self.books"),
        (Some(20), None, "        .iter()"),
        (Some(21), None, "        .filter(|book| book.matches(text))"),
        (Some(22), None, "        .map(|book| book.id).collect()"),
        (None, Some(19), "    let words = split_words(text);"),
        (None, Some(20), "    let Some(first) = words.first() else {"),
        (None, Some(21), "        return Vec::new();"),
        (None, Some(22), "    };"),
        (None, Some(23), "    let mut found = self.lookup(first);"),
        (None, Some(24), "    for word in &words[1..] {"),
        (
            None,
            Some(25),
            "        found.retain(|id| self.has(word, id));",
        ),
        (None, Some(26), "    }"),
        (None, Some(27), "    found"),
        (Some(23), Some(28), "}"),
    ];
    let search = [
        (Some(7), Some(7), "impl SearchBox {"),
        (Some(8), None, "    fn run(&self, text: String) {"),
        (None, Some(8), "    fn run(&self, text: &str) {"),
        (
            Some(9),
            Some(9),
            "        let found = self.index.search(text);",
        ),
    ];
    let code_line = |(old, new, text): (Option<u32>, Option<u32>, &'static str)| {
        let status = cx.theme().status();
        let (sign, background) = match (old, new) {
            (Some(_), None) => ("-", Some(status.deleted_background)),
            (None, Some(_)) => ("+", Some(status.created_background)),
            _ => (" ", None),
        };
        let number = |number: Option<u32>| {
            h_flex().w_8().justify_end().child(
                Label::new(number.map(|number| number.to_string()).unwrap_or_default())
                    .size(LabelSize::Small)
                    .color(Color::Muted)
                    .buffer_font(cx),
            )
        };
        h_flex()
            .w_full()
            .h(px(21.))
            .gap_2()
            .when_some(background, |this, background| this.bg(background))
            .child(number(old))
            .child(number(new))
            .child(Label::new(sign).color(Color::Muted).buffer_font(cx))
            .child(Label::new(text.replace(' ', "\u{a0}")).buffer_font(cx))
    };
    let file_header = |path: &'static str, added: &'static str, removed: &'static str| {
        h_flex()
            .w_full()
            .h_9()
            .px_3()
            .justify_between()
            .bg(colors.editor_subheader_background)
            .child(Label::new(path).buffer_font(cx))
            .child(counts(added, removed))
    };
    v_flex()
        .flex_1()
        .min_h_0()
        .child(
            v_flex()
                .flex_none()
                .px_8()
                .py_3()
                .gap_1()
                .border_b_1()
                .border_color(colors.border)
                .child(Label::new(
                    "Search now uses a word index, so it no longer reads every book.",
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Small)
                                .color(Color::Success),
                        )
                        .child(note("142 tests passed on the laptop")),
                ),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_start()
                .child(
                    v_flex()
                        .w(px(208.))
                        .flex_none()
                        .h_full()
                        .border_r_1()
                        .border_color(colors.border)
                        .child(h_flex().h_9().px_3().child(note("4 files changed")))
                        .children(files.into_iter().enumerate().map(
                            |(index, (name, added, removed))| {
                                h_flex()
                                    .h_8()
                                    .px_3()
                                    .justify_between()
                                    .when(index == 0, |this| this.bg(colors.element_selected))
                                    .child(Label::new(name))
                                    .child(counts(added, removed))
                            },
                        )),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .h_full()
                        .overflow_hidden()
                        .bg(colors.editor_background)
                        .child(file_header("src/index.rs", "+9", "-4"))
                        .children(index.map(code_line))
                        .child(file_header("src/search.rs", "+12", "-3"))
                        .children(search.map(code_line)),
                ),
        )
        .when(page == "ask_changes", |this| {
            this.child(
                v_flex()
                    .flex_none()
                    .px_8()
                    .py_4()
                    .gap_3()
                    .border_t_1()
                    .border_color(colors.border)
                    .child(Label::new("What should change?").weight(FontWeight::SEMIBOLD))
                    .child(text_area(
                        "Also find books when a word has a typing mistake.",
                        cx,
                    ))
                    .child(
                        h_flex()
                            .justify_between()
                            .child(note("Claude goes on with this task on the laptop."))
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(side_button("cancel-changes", "Cancel"))
                                    .child(main_button("send-changes", "Send")),
                            ),
                    ),
            )
        })
        .into_any_element()
}

fn bar(page: &str, cx: &App) -> Option<Div> {
    let (icon, color, title, description, actions) = match page {
        "stopped" => (
            IconName::Stop,
            Color::Muted,
            "You stopped this task on the desktop at 14:32",
            "2 files changed so far. They are kept.",
            vec![
                red_button("discard", "Discard"),
                side_button("view-changes", "View changes"),
                main_button("continue", "Continue"),
            ],
        ),
        "review" => (
            IconName::Eye,
            Color::Accent,
            "Approve merges this into dev on the laptop",
            "Nothing is pushed to GitHub.",
            vec![
                red_button("discard", "Discard"),
                side_button("ask-for-changes", "Ask for changes"),
                main_button("approve", "Approve"),
            ],
        ),
        "conflict" => (
            IconName::Warning,
            Color::Warning,
            "This does not fit on dev anymore",
            "search.rs was changed in dev after this task started.",
            vec![
                red_button("discard", "Discard"),
                main_button("fix", "Let the task fix it"),
            ],
        ),
        "approved" => (
            IconName::GitBranch,
            Color::Accent,
            "1 change on the laptop is not on GitHub yet",
            "Push it, then you can pull it on this PC.",
            vec![
                side_button("not-now", "Not now"),
                main_button("push", "Push"),
            ],
        ),
        "laptop_off" => (
            IconName::Warning,
            Color::Warning,
            "Qwen is not available while the laptop is off.",
            "Continue this chat and Find duplicate books with your ChatGPT subscription?",
            vec![
                side_button("wait", "Wait for the laptop"),
                main_button("use-gpt-luna", "Use GPT Luna"),
            ],
        ),
        _ => return None,
    };
    Some(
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
            .child(h_flex().flex_none().gap_2().children(actions)),
    )
}

fn message_box(page: &str, cx: &App) -> Div {
    let (placeholder, pc) = match page {
        "follow" => (
            "Message this task. It reads it after this step.",
            "Runs on: Laptop",
        ),
        "stopped" | "permission" => ("Message this task", "Runs on: Laptop"),
        _ => ("Give a task or ask a question", "Runs on: Desktop"),
    };
    let small_picker = |id: &'static str, value: &'static str| {
        Button::new(id, value)
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .end_icon(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
    };
    v_flex()
        .flex_none()
        .w_full()
        .h(px(127.))
        .px_8()
        .pt_3()
        .pb_2()
        .justify_between()
        .border_t_1()
        .border_color(cx.theme().colors().border)
        .bg(cx.theme().colors().editor_background)
        .child(
            Label::new(placeholder)
                .color(Color::Placeholder)
                .buffer_font(cx),
        )
        .child(
            h_flex()
                .justify_between()
                .child(
                    IconButton::new("add-context", IconName::Plus)
                        .icon_size(IconSize::Small)
                        .icon_color(Color::Muted),
                )
                .child(
                    h_flex()
                        .gap_1()
                        .child(
                            PopoverMenu::new("tasks-run-on")
                                .trigger_with_tooltip(
                                    small_picker("tasks-run-on-button", pc),
                                    Tooltip::text("Choose which PC runs this chat"),
                                )
                                .anchor(gpui::Anchor::BottomRight)
                                .menu(move |window, cx| {
                                    Some(ContextMenu::build(window, cx, move |menu, _, _| {
                                        chat::pc_choices(
                                            menu.header("Run this chat and its new tasks on"),
                                            crate::Pc::Desktop,
                                        )
                                        .separator()
                                        .custom_row(
                                            |_, _| {
                                                note("Tasks that already run stay where they are.")
                                                    .into_any_element()
                                            },
                                        )
                                    }))
                                }),
                        )
                        .child(small_picker("task-model", QWEN))
                        .children(voice::voice_buttons(cx))
                        .child(if page == "follow" {
                            IconButton::new("stop", IconName::Stop)
                                .icon_color(Color::Error)
                                .style(ButtonStyle::Tinted(TintColor::Error))
                        } else {
                            IconButton::new("send", IconName::Send)
                                .style(ButtonStyle::Filled)
                                .disabled(true)
                                .icon_color(Color::Muted)
                        }),
                ),
        )
}

fn task_panel(page: &str, open_task: Option<&'static str>, cx: &App) -> Div {
    let colors = cx.theme().colors();
    let (groups, done) = tasks(page);
    let waiting = groups.iter().any(|(group, _)| *group == Group::Waiting);
    let laptop_off = preview(cx).is_some_and(|preview| preview.connection == Connection::Off);
    let group_header = |label: &'static str, color: Color, count: usize, icon: IconName| {
        h_flex()
            .px_1()
            .gap_1p5()
            .child(Icon::new(icon).size(IconSize::XSmall).color(Color::Muted))
            .child(
                Label::new(label)
                    .size(LabelSize::Small)
                    .weight(FontWeight::SEMIBOLD)
                    .color(color),
            )
            .child(note(count.to_string()))
    };
    let slot = || {
        div().flex_1().h_1().rounded_full().bg(if laptop_off {
            colors.border
        } else {
            working_color(cx).color(cx)
        })
    };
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
                .child(side_button("new-task", "New task")),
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
                .children(groups.into_iter().map(|(group, tasks)| {
                    let (label, color) = match group {
                        Group::NeedsInput => ("Needs your input", Color::Warning),
                        Group::Review => ("Ready for review", Color::Accent),
                        Group::Working => ("Working", working_color(cx)),
                        Group::Waiting => ("Waiting", Color::Default),
                    };
                    v_flex()
                        .gap_1()
                        .child(group_header(
                            label,
                            color,
                            tasks.len(),
                            IconName::ChevronDown,
                        ))
                        .children(tasks.into_iter().map(|(title, state, model)| {
                            let icon = match group {
                                Group::NeedsInput => Icon::new(IconName::CircleHelp)
                                    .size(IconSize::Small)
                                    .color(color)
                                    .into_any_element(),
                                Group::Review => Icon::new(IconName::Eye)
                                    .size(IconSize::Small)
                                    .color(color)
                                    .into_any_element(),
                                Group::Working => spinner(cx),
                                Group::Waiting => muted_icon(IconName::Clock),
                            };
                            h_flex()
                                .items_start()
                                .px_1()
                                .py_1()
                                .gap_2()
                                .rounded_md()
                                .when(open_task == Some(title), |this| {
                                    this.bg(colors.element_selected)
                                })
                                .child(div().pt_1().child(icon))
                                .child(
                                    v_flex().flex_1().min_w_0().child(Label::new(title)).child(
                                        h_flex()
                                            .justify_between()
                                            .gap_2()
                                            .child(note(state).truncate())
                                            .child(note(model)),
                                    ),
                                )
                        }))
                }))
                .child(group_header(
                    "Done",
                    Color::Success,
                    done,
                    IconName::ChevronRight,
                )),
        )
        .child(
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
                        .child(note(if laptop_off {
                            "Laptop off"
                        } else if waiting {
                            "2 of 2 in use, 1 waiting"
                        } else {
                            "2 of 2 in use"
                        })),
                )
                .child(h_flex().gap_1().child(slot()).child(slot()))
                .child(
                    h_flex()
                        .justify_between()
                        .child(Label::new("Weekly limit left").size(LabelSize::Small))
                        .child(note("Claude 38%, ChatGPT 71%")),
                ),
        )
}

pub(crate) fn usage(cx: &App) -> AnyElement {
    let limit = |id: &'static str, label: &'static str, left: f32, resets: &'static str| {
        v_flex()
            .flex_1()
            .gap_1p5()
            .child(
                h_flex()
                    .justify_between()
                    .child(Label::new(label))
                    .child(Label::new(format!("{left}% left")).weight(FontWeight::SEMIBOLD)),
            )
            .child(ProgressBar::new(id, left, 100., cx))
            .child(note(resets))
    };
    let plan = |name: &'static str| {
        div()
            .w(rems(7.))
            .flex_none()
            .child(Label::new(name).weight(FontWeight::SEMIBOLD))
    };
    let section = |title: &'static str| {
        Label::new(title)
            .size(LabelSize::Large)
            .weight(FontWeight::SEMIBOLD)
    };
    let number = |value: &'static str, label: &'static str| {
        v_flex()
            .flex_1()
            .child(Headline::new(value).size(HeadlineSize::Medium))
            .child(note(label))
    };
    let model = |name: &'static str, tasks: &'static str, tokens: &'static str, muted: bool| {
        let color = if muted { Color::Muted } else { Color::Default };
        h_flex()
            .py_1p5()
            .child(div().flex_1().child(Label::new(name).color(color)))
            .child(
                h_flex()
                    .w(rems(8.))
                    .justify_end()
                    .child(Label::new(tasks).color(color)),
            )
            .child(
                h_flex()
                    .w(rems(8.))
                    .justify_end()
                    .child(Label::new(tokens).color(color)),
            )
    };
    div()
        .id("usage")
        .size_full()
        .overflow_y_scroll()
        .child(
            v_flex()
                .w_full()
                .max_w(rems(52.))
                .mx_auto()
                .px_6()
                .py_8()
                .gap_4()
                .child(Headline::new("Usage").size(HeadlineSize::Large))
                .child(
                    h_flex()
                        .justify_between()
                        .child(section("Left on your plans"))
                        .child(note("Updated 2 min ago")),
                )
                .child(
                    h_flex()
                        .gap_6()
                        .child(plan("Claude"))
                        .child(limit(
                            "claude-5h",
                            "5-hour limit",
                            64.,
                            "Resets today at 18:40",
                        ))
                        .child(limit(
                            "claude-week",
                            "Weekly limit",
                            38.,
                            "Resets Friday at 09:00",
                        )),
                )
                .child(line(cx))
                .child(
                    h_flex()
                        .gap_6()
                        .child(plan("ChatGPT"))
                        .child(limit(
                            "chatgpt-5h",
                            "5-hour limit",
                            81.,
                            "Resets today at 20:15",
                        ))
                        .child(limit(
                            "chatgpt-week",
                            "Weekly limit",
                            71.,
                            "Resets Sunday at 12:00",
                        )),
                )
                .child(line(cx))
                .child(
                    h_flex()
                        .gap_6()
                        .child(plan("Antigravity"))
                        .child(
                            div().flex_1().child(
                                Label::new(
                                    "Antigravity does not share its limits with other apps.",
                                )
                                .color(Color::Muted),
                            ),
                        )
                        .child(side_button("open-antigravity", "Open Antigravity")),
                )
                .child(line(cx))
                .child(
                    h_flex()
                        .pt_3()
                        .justify_between()
                        .child(section("Done by your local model"))
                        .child(picker("period", "This week")),
                )
                .child(
                    h_flex()
                        .child(number("41 of 52", "tasks done by Qwen4 35B"))
                        .child(number("18.4M", "tokens on your laptop"))
                        .child(number("About $46", "Estimated API value")),
                )
                .child(note(
                    "Input 12M  ·  Output 2.4M  ·  Cache reads 3M  ·  Cache writes 1M",
                ))
                .child(
                    h_flex()
                        .gap_2()
                        .child(Label::new("Compare with").color(Color::Muted))
                        .child(picker("compare-with", "Claude"))
                        .child(
                            Button::new("edit-prices", "Edit prices in Settings")
                                .color(Color::Accent),
                        ),
                )
                .child(note(
                    "This estimate uses API prices. Your subscription bill stays the same.",
                ))
                .child(
                    v_flex()
                        .pt_3()
                        .child(section("By model"))
                        .child(model("Model", "Tasks", "Tokens", true))
                        .child(line(cx))
                        .child(model("Qwen4 35B (local)", "41", "18.4M", false))
                        .child(line(cx))
                        .child(model("Claude", "7", "3.1M", false))
                        .child(line(cx))
                        .child(model("ChatGPT", "4", "1.6M", false)),
                ),
        )
        .into_any_element()
}

pub fn coordinator_settings_page(
    scroll: &ScrollHandle,
    _: &mut Window,
    cx: &mut App,
) -> AnyElement {
    let sections: [(&'static str, &[(&'static str, &'static str)]); 4] = [
        (
            "Where tasks run",
            &[("New chats and tasks run on", "The PC where I start them")],
        ),
        (
            "Local agents",
            &[
                ("Coordinator model", QWEN),
                ("Local slots, including subagents", "2"),
                ("When local slots are full", "Wait"),
            ],
        ),
        (
            "Model by task type",
            &[
                ("Research", QWEN),
                ("Write code", QWEN),
                ("Tests", QWEN),
                ("Code review", QWEN),
                ("Heavy work", "Claude (cloud)"),
            ],
        ),
        (
            "Permissions",
            &[
                ("Read files", "Always allow"),
                ("Edit files", "Always allow"),
                ("Delete files", "Ask first"),
                ("Run commands", "Ask first"),
                ("Push to GitHub", "Ask first"),
                ("Merge", "Ask first"),
                ("Use a cloud model", "Ask first"),
                ("Save agreements and decisions in Second Brain", "Ask first"),
            ],
        ),
    ];
    let header = |title: &'static str| {
        v_flex()
            .gap_1()
            .child(Label::new(title).color(Color::Accent))
            .child(line(cx))
    };
    let price = |label: &'static str, value: &'static str| {
        v_flex()
            .flex_1()
            .gap_1()
            .child(note(label))
            .child(crate::parts::field(value, cx))
    };
    v_flex()
        .id("coordinator-settings")
        .size_full()
        .pt_2p5()
        .px_8()
        .pb_16()
        .gap_5()
        .track_scroll(scroll)
        .overflow_y_scroll()
        .child(
            v_flex()
                .gap_1()
                .child(Headline::new("Coordinator").size(HeadlineSize::Large))
                .child(
                    Label::new("These settings count for tasks that run on this PC.")
                        .color(Color::Muted),
                ),
        )
        .children(sections.into_iter().map(|(title, rows)| {
            v_flex()
                .gap_2()
                .child(header(title))
                .children(rows.iter().map(|(label, value)| {
                    h_flex()
                        .justify_between()
                        .child(Label::new(*label))
                        .child(div().w(rems(16.)).child(wide_picker(*value, cx)))
                }))
        }))
        .child(
            v_flex()
                .gap_2()
                .child(header("API prices"))
                .child(note(
                    "USD per million tokens. Used for the estimate on the Usage page.",
                ))
                .child(
                    h_flex()
                        .gap_3()
                        .child(
                            v_flex()
                                .flex_1()
                                .gap_1()
                                .child(note("Model"))
                                .child(wide_picker("Claude", cx)),
                        )
                        .child(price("Input", "$2.00"))
                        .child(price("Output", "$8.00"))
                        .child(price("Cache read", "$0.20"))
                        .child(price("Cache write", "$2.20")),
                ),
        )
        .into_any_element()
}
