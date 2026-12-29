use gpui::{AnyElement, App, Div, SharedString, prelude::*};
use ui::{Indicator, ProgressBar, TintColor, Tooltip, prelude::*};

use crate::{
    names,
    parts::{buttons, main_button, note, side_button, working_color},
    preview,
};

const QUIET: [f32; 24] = [
    2., 3., 5., 3., 2., 4., 6., 4., 3., 2., 3., 5., 3., 2., 2., 4., 3., 6., 4., 2., 3., 4., 2., 3.,
];
const TALKING: [f32; 24] = [
    6., 10., 17., 12., 8., 14., 20., 13., 7., 5., 11., 18., 13., 6., 9., 16., 19., 11., 6., 12.,
    8., 14., 9., 16.,
];

fn sound(bars: [f32; 24], color: Color, cx: &App) -> Div {
    h_flex().h_5().gap_1().children(bars.map(|height| {
        div()
            .w(px(3.))
            .h(px(height))
            .rounded_full()
            .bg(color.color(cx))
    }))
}

const TASK: &str = "Update the README";

fn voice_button(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    active: bool,
) -> IconButton {
    IconButton::new(id, icon)
        .icon_size(IconSize::Small)
        .icon_color(if active { Color::Accent } else { Color::Muted })
        .when(active, |this| {
            this.style(ButtonStyle::Tinted(TintColor::Accent))
        })
        .tooltip(Tooltip::text(tooltip))
}

/// The two ways to talk, before Send.
pub fn voice_buttons(cx: &App) -> Option<AnyElement> {
    let voice = preview(cx)?.voice.as_str();
    let chats = !matches!(
        voice,
        "" | "off"
            | "dictating"
            | "setup"
            | "downloading"
            | "download_stopped"
            | "no_microphone"
            | "no_model"
            | "blocked"
    );
    Some(
        h_flex()
            .gap_1()
            .child(voice_button(
                "dictate",
                IconName::Mic,
                "Dictate",
                voice == "dictating",
            ))
            .child(voice_button(
                "voice-chat-mode",
                IconName::VoiceChat,
                "Voice Chat",
                chats,
            ))
            .into_any_element(),
    )
}

/// In place of the model picker while no model is chosen.
pub fn no_model_button(cx: &App) -> Option<AnyElement> {
    (preview(cx)?.voice == "no_model").then(|| {
        Button::new("no-model", "Select a Model")
            .label_size(LabelSize::Small)
            .color(Color::Muted)
            .end_icon(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            )
            .into_any_element()
    })
}

/// What happened to the task that was started by voice, for the thread list.
pub(crate) fn task_line(title: &str, cx: &App) -> Option<(&'static str, Color)> {
    if title != TASK {
        return None;
    }
    match preview(cx)?.voice.as_str() {
        "started" => Some(("Working", working_color(cx))),
        "needs_input" => Some(("Needs your input", Color::Warning)),
        "ready_for_review" => Some(("Ready for review", Color::Accent)),
        _ => None,
    }
}

pub fn thread_icon(title: &str, cx: &App) -> Option<IconName> {
    task_line(title, cx)
        .map(|_| IconName::AiClaude)
        .or_else(|| crate::scheduled_tasks::thread_icon(title))
}

fn dot_and_label(label: &'static str, color: Color) -> Div {
    h_flex()
        .flex_none()
        .gap_2()
        .child(Indicator::dot().color(color))
        .child(Label::new(label).color(color))
}

fn row(content: impl IntoElement, actions: impl IntoIterator<Item = Button>) -> Div {
    h_flex()
        .w_full()
        .min_h_8()
        .gap_3()
        .justify_between()
        .child(div().flex_1().min_w_0().child(content))
        .child(buttons(actions).flex_none())
}

fn message(title: impl Into<SharedString>, color: Color, text: impl Into<SharedString>) -> Div {
    v_flex()
        .child(Label::new(title).color(color))
        .child(note(text))
}

fn state(
    label: &'static str,
    color: Color,
    bars: Option<[f32; 24]>,
    text: &'static str,
    cx: &App,
) -> Div {
    h_flex()
        .gap_3()
        .child(dot_and_label(label, color))
        .children(bars.map(|bars| sound(bars, color, cx)))
        .when(!text.is_empty(), |this| this.child(note(text)))
}

fn question(label: &'static str, hint: &'static str) -> Div {
    h_flex()
        .w_full()
        .gap_3()
        .child(dot_and_label(label, Color::Accent))
        .child(
            div()
                .flex_1()
                .child(Label::new(TASK).weight(gpui::FontWeight::SEMIBOLD)),
        )
        .child(note(hint))
}

fn choice(label: &'static str, value: &'static str) -> Div {
    v_flex().flex_1().gap_1().child(note(label)).child(
        Button::new(label, value)
            .full_width()
            .size(ButtonSize::Medium)
            .style(ButtonStyle::Outlined)
            .end_icon(
                Icon::new(IconName::ChevronDown)
                    .size(IconSize::XSmall)
                    .color(Color::Muted),
            ),
    )
}

/// Everything about talking, on top of the message box.
pub fn voice_strip(cx: &App) -> Option<AnyElement> {
    let mute = || side_button("voice-mute", "Mute");
    let end = || side_button("voice-end", "End");
    let content = match preview(cx)?.voice.as_str() {
        "setup" => row(
            message(
                "Set up voice",
                Color::Default,
                "One download of 617 MB. Your voice then becomes text on this PC.",
            ),
            [
                main_button("voice-download", "Download"),
                side_button("voice-later", "Not now"),
            ],
        ),
        "downloading" => row(
            v_flex()
                .gap_1p5()
                .child(Label::new("Downloading voice, 240 of 617 MB"))
                .child(ProgressBar::new("voice-progress", 240., 617., cx)),
            [side_button("voice-cancel", "Cancel")],
        ),
        "download_stopped" => row(
            message(
                "Download stopped",
                Color::Error,
                "Check your internet connection and try again.",
            ),
            [
                side_button("voice-later", "Not now"),
                main_button("voice-retry", "Try again"),
            ],
        ),
        "dictating" => row(
            state(
                "Dictating",
                Color::Accent,
                Some(TALKING),
                "Nothing is sent until you press Send",
                cx,
            ),
            [side_button("voice-done", "Done")],
        ),
        "listening" => row(
            state("Listening", Color::Accent, Some(QUIET), "", cx),
            [mute(), end()],
        ),
        "hearing" => row(
            state("Hearing you", Color::Accent, Some(TALKING), "", cx),
            [mute(), end()],
        ),
        "thinking" => row(
            state("Thinking", Color::Muted, None, "", cx),
            [mute(), end()],
        ),
        "working" => row(
            state("Working", Color::Accent, None, "Editing export.rs", cx),
            [side_button("voice-stop-work", "Stop work"), mute(), end()],
        ),
        "speaking" => row(
            state(
                "Speaking",
                Color::Success,
                Some(TALKING),
                "Talk to interrupt",
                cx,
            ),
            [side_button("voice-skip", "Skip"), mute(), end()],
        ),
        "muted" => row(
            state(
                "Microphone muted",
                Color::Warning,
                None,
                "Answers are still read aloud",
                cx,
            ),
            [main_button("voice-unmute", "Unmute"), end()],
        ),
        "no_model" => row(
            message(
                "No model selected",
                Color::Warning,
                "Your words stay in the message box.",
            ),
            [
                main_button("voice-model", "Select model"),
                side_button("voice-close", "Close"),
            ],
        ),
        "which_project" => v_flex()
            .gap_2()
            .child(question("In which project?", "Say the name"))
            .child(buttons([
                side_button("voice-zed", "zed"),
                side_button("voice-game", names::GAME_PROJECT),
                side_button("voice-app", names::APP_PROJECT),
                side_button("voice-cancel", "Cancel"),
            ])),
        "confirm" => v_flex()
            .gap_2()
            .child(question("Start this task?", "Say yes or no"))
            .child(
                h_flex()
                    .w_full()
                    .items_end()
                    .gap_2()
                    .child(choice("Project", "zed"))
                    .child(choice("Agent", "Claude"))
                    .child(choice("Runs on", "Desktop"))
                    .child(side_button("voice-cancel", "Cancel"))
                    .child(main_button("voice-start", "Start")),
            ),
        "started" => row(
            message(
                "Task started",
                Color::Success,
                format!("{TASK}: zed, Claude, Desktop"),
            ),
            [side_button("voice-open", "Open"), mute(), end()],
        ),
        "needs_input" => row(
            message(
                format!("{TASK} needs your input"),
                Color::Warning,
                "Can I run the tests?",
            ),
            [
                main_button("voice-open", "Open"),
                side_button("voice-later", "Later"),
            ],
        ),
        "ready_for_review" => row(
            message(
                format!("{TASK} is ready for review"),
                Color::Accent,
                "2 files changed",
            ),
            [
                main_button("voice-open", "Open"),
                side_button("voice-later", "Later"),
            ],
        ),
        "no_microphone" => row(
            message(
                "No microphone found",
                Color::Error,
                "Connect a microphone, or choose another one.",
            ),
            [
                side_button("voice-settings", "Settings"),
                main_button("voice-retry", "Try again"),
            ],
        ),
        "blocked" => row(
            message(
                "Windows blocks the microphone",
                Color::Error,
                "Allow desktop apps to use it in Windows settings.",
            ),
            [
                side_button("voice-close", "Close"),
                main_button("voice-windows", "Open Windows settings"),
            ],
        ),
        "unclear" => row(
            message(
                "Didn't catch that",
                Color::Warning,
                "Say it again. Nothing was sent.",
            ),
            [end()],
        ),
        "model_off" => row(
            message(
                "Qwen4 is not reachable",
                Color::Warning,
                "The laptop is off. GPT Luna uses your ChatGPT subscription.",
            ),
            [
                side_button("voice-retry", "Try again"),
                main_button("voice-luna", "Use GPT Luna"),
            ],
        ),
        "task_failed" => row(
            message(
                "Task not started",
                Color::Error,
                format!("{TASK}: Claude is not signed in."),
            ),
            [
                side_button("voice-other", "Other agent"),
                main_button("voice-sign-in", "Sign in"),
            ],
        ),
        _ => return None,
    };
    Some(
        div()
            .w_full()
            .px_8()
            .py_2()
            .border_t_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().panel_background)
            .child(content)
            .into_any_element(),
    )
}
