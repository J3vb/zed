//! Commands that go on while the agent does something else.

use std::rc::Rc;

use gpui::{AnyElement, App, SharedString, Window, prelude::*};
use ui::{CommonAnimationExt as _, prelude::*};

type Click = Rc<dyn Fn(&mut Window, &mut App)>;

pub struct BackgroundCommand {
    pub command: SharedString,
    /// As "4m".
    pub time: SharedString,
    pub view_log: Click,
    pub stop: Click,
}

/// Above the message box of the chat that started the commands.
pub fn background_strip(commands: Vec<BackgroundCommand>, cx: &App) -> AnyElement {
    let colors = cx.theme().colors();
    let rows = commands.into_iter().enumerate().map(|(index, command)| {
        let (view_log, stop) = (command.view_log, command.stop);
        h_flex()
            .w_full()
            .gap_2()
            .child(
                Icon::new(IconName::LoadCircle)
                    .size(IconSize::Small)
                    .color(Color::Custom(colors.terminal_ansi_cyan))
                    .with_rotate_animation(2),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_3()
                    .child(
                        Label::new(command.command)
                            .size(LabelSize::Small)
                            .buffer_font(cx)
                            .truncate(),
                    )
                    .child(
                        Label::new(format!("running, {}", command.time))
                            .size(LabelSize::Small)
                            .color(Color::Muted),
                    ),
            )
            .child(
                Button::new(("view-log", index), "View log")
                    .style(ButtonStyle::Outlined)
                    .label_size(LabelSize::Small)
                    .on_click(move |_, window, cx| view_log(window, cx)),
            )
            .child(
                Button::new(("stop-command", index), "Stop")
                    .style(ButtonStyle::Outlined)
                    .label_size(LabelSize::Small)
                    .color(Color::Error)
                    .on_click(move |_, window, cx| stop(window, cx)),
            )
    });
    v_flex()
        .w_full()
        .px_4()
        .py_2()
        .gap_2()
        .border_t_1()
        .border_color(colors.border)
        .children(rows)
        .into_any_element()
}
