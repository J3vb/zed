use gpui::{AnyElement, App, SharedString, prelude::*};
use ui::{
    AgentThreadStatus, Callout, CommonAnimationExt, ContextMenu, PopoverMenu, Severity, Tooltip,
    prelude::*,
};

use crate::{
    Connection, Pc, SETTINGS_PATH,
    parts::{main_button, note, side_button, working_color},
    preview, scheduled_tasks,
};

/// The other PC, at the far right of the title bar.
pub fn title_bar_button(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    if preview.connection == Connection::NotSetUp {
        return None;
    }
    let other = preview.pc.other();
    let connected = preview.connection == Connection::Connected;
    let needs_update = connected && preview.settings == "update";
    let icon = match (other, connected) {
        _ if needs_update => other.icon(),
        (Pc::Laptop, true) => IconName::LaptopCheck,
        (Pc::Laptop, false) => IconName::LaptopOff,
        (Pc::Desktop, true) => IconName::ScreenCheck,
        (Pc::Desktop, false) => IconName::ScreenOff,
    };
    let color = match (other, connected) {
        _ if needs_update => Color::Warning,
        (_, true) => Color::Success,
        (Pc::Laptop, false) => Color::Warning,
        (Pc::Desktop, false) => Color::Muted,
    };
    let (title, meta) = match preview.connection {
        _ if needs_update => (
            format!("{} connected", other.label()),
            "Waiting for the update",
        ),
        Connection::Connected => (format!("{} connected", other.label()), "Everything synced"),
        Connection::NotFound => (format!("{} not found", other.label()), "1 change to sync"),
        _ if other == Pc::Laptop => (format!("{} off", other.label()), "1 chat to sync"),
        _ => (
            format!("{} off", other.label()),
            "Syncs when it is on again",
        ),
    };
    Some(
        IconButton::new("other-pc", icon)
            .icon_size(IconSize::Medium)
            .icon_color(color)
            .tooltip(move |_, cx| Tooltip::with_meta(title.clone(), None, meta, cx))
            .on_click(|_, window, cx| {
                let action = zed_actions::OpenSettingsAt {
                    path: SETTINGS_PATH.to_string(),
                    target: None,
                };
                window.dispatch_action(Box::new(action), cx);
            })
            .into_any_element(),
    )
}

/// Before the PCs are connected, each one only lists its own chats.
pub fn is_unknown_thread(title: &str, cx: &App) -> bool {
    if scheduled_tasks::is_hidden(title, cx) {
        return true;
    }
    preview(cx).is_some_and(|preview| {
        let place = if title == "Simple greeting" {
            Pc::Laptop
        } else {
            Pc::Desktop
        };
        preview.connection == Connection::NotSetUp && preview.pc != place
    })
}

/// The line below a thread's title: where it runs, or its state.
pub fn thread_line(
    title: &str,
    status: AgentThreadStatus,
    time: &str,
    cx: &App,
) -> Option<(SharedString, Color)> {
    let preview = preview(cx)?;
    if preview.connection == Connection::NotSetUp {
        return None;
    }
    if let Some((line, color)) =
        crate::voice::task_line(title, cx).or_else(|| scheduled_tasks::thread_line(title, cx))
    {
        return Some((line.into(), color));
    }
    let laptop_works = preview.pc == Pc::Laptop && status == AgentThreadStatus::Running;
    Some(if laptop_works {
        ("Working on the laptop".into(), working_color(cx))
    } else if status == AgentThreadStatus::Running {
        ("Working on the desktop".into(), working_color(cx))
    } else if title == "Add an export test" {
        ("Desktop, not synced yet".into(), Color::Warning)
    } else {
        let place = if title == "Simple greeting" {
            "Laptop"
        } else {
            "Desktop"
        };
        (format!("{place}, {time}").into(), Color::Muted)
    })
}

pub fn project_badge(project: &str, cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    (project == "zed" && preview.pc == Pc::Desktop && preview.connection == Connection::Connected)
        .then(|| {
            Label::new("3 not in Git")
                .size(LabelSize::Small)
                .color(Color::Warning)
                .into_any_element()
        })
}

pub fn runs_on_selector(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    let selected = if scheduled_tasks::is_open_chat(cx) {
        Pc::Laptop
    } else {
        preview.pc
    };
    Some(
        PopoverMenu::new("runs-on-menu")
            .trigger_with_tooltip(
                Button::new("runs-on", format!("Runs on: {}", selected.label()))
                    .label_size(LabelSize::Small)
                    .color(Color::Muted)
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                Tooltip::text("Choose which PC runs tools and tests"),
            )
            .anchor(gpui::Anchor::BottomRight)
            .menu(move |window, cx| {
                Some(ContextMenu::build(window, cx, move |menu, _, _| {
                    pc_choices(menu.header("Run tools and tests on"), selected)
                }))
            })
            .into_any_element(),
    )
}

pub(crate) fn pc_choices(mut menu: ContextMenu, selected: Pc) -> ContextMenu {
    for (pc, description) in [
        (Pc::Desktop, "Stops when this PC is off"),
        (Pc::Laptop, "Goes on when this PC is off"),
    ] {
        menu = menu.custom_entry(
            move |_, _| {
                h_flex()
                    .w(rems(15.))
                    .py_1()
                    .justify_between()
                    .child(
                        v_flex()
                            .child(Label::new(pc.label()))
                            .child(note(description)),
                    )
                    .when(pc == selected, |this| {
                        this.child(
                            Icon::new(IconName::Check)
                                .size(IconSize::Small)
                                .color(Color::Accent),
                        )
                    })
                    .into_any_element()
            },
            |_, _| {},
        );
    }
    menu
}

/// Shown right below the last message of the person.
pub fn chat_step(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    if scheduled_tasks::is_open_chat(cx) {
        return Some(scheduled_tasks::chat_step(cx));
    }
    (preview.chat == "moved").then(|| {
        v_flex()
            .px_5()
            .py_2()
            .gap_2()
            .child(note(
                "Moved from the desktop. Files pulled from Git, branch dev.",
            ))
            .child(
                h_flex()
                    .gap_1p5()
                    .child(
                        Icon::new(IconName::LoadCircle)
                            .size(IconSize::Small)
                            .color(working_color(cx))
                            .with_rotate_animation(2),
                    )
                    .child(
                        Label::new("Running the tests on the laptop")
                            .size(LabelSize::Small)
                            .color(working_color(cx)),
                    ),
            )
            .into_any_element()
    })
}

/// Shown above the message box.
pub fn chat_banner(cx: &App) -> Option<AnyElement> {
    let preview = preview(cx)?;
    if scheduled_tasks::is_open_chat(cx) {
        return Some(scheduled_tasks::chat_banner(cx));
    }
    (preview.chat == "model_off").then(|| {
        Callout::new()
            .severity(Severity::Warning)
            .icon(IconName::Warning)
            .title("Qwen is not available while the laptop is off.")
            .description("Continue this chat with your ChatGPT subscription?")
            .actions_slot(
                h_flex()
                    .gap_1()
                    .child(side_button("wait-for-laptop", "Wait for the laptop"))
                    .child(main_button("use-gpt-luna", "Use GPT Luna")),
            )
            .into_any_element()
    })
}

/// Beside a model in the model list.
pub fn model_note(model: &str, cx: &App) -> Option<SharedString> {
    let preview = preview(cx)?;
    (model.starts_with("Qwen") && preview.connection == Connection::Off)
        .then(|| "Laptop is off".into())
}
