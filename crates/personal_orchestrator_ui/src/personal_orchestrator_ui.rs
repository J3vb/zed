mod chat;
mod conversation;
mod navigation;
mod settings;
mod tasks;
#[cfg(test)]
mod tests;
mod usage;

use gpui::{App, ElementId, Window, prelude::*};
use ui::{ContextMenu, DropdownMenu, DropdownStyle, prelude::*};

pub use chat::ProjectChat;
pub use navigation::project_links;
pub use settings::settings;
pub use usage::UsagePage;

pub const SETTINGS_PATH: &str = "personal_orchestrator";

fn open_settings(window: &mut Window, cx: &mut App) {
    window.dispatch_action(
        Box::new(zed_actions::OpenSettingsAt {
            path: SETTINGS_PATH.into(),
            target: Some(zed_actions::OpenSettingsAtTarget::User),
        }),
        cx,
    );
}

fn caption(label: impl Into<SharedString>) -> Label {
    Label::new(label).size(LabelSize::Small).color(Color::Muted)
}

fn heading(label: impl Into<SharedString>) -> Headline {
    Headline::new(label).size(HeadlineSize::Medium)
}

fn connection(cx: &App) -> Div {
    let status = personal_network_ui::coordinator::status(cx);
    let offline = status == "Laptop disconnected" || status == "Sharing paused";
    h_flex()
        .gap_1p5()
        .child(
            Icon::new(IconName::Server)
                .size(IconSize::Small)
                .color(if offline {
                    Color::Warning
                } else {
                    Color::Created
                }),
        )
        .child(caption(status))
}

fn dropdown<T: Clone + 'static>(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    options: Vec<(String, T)>,
    window: &mut Window,
    cx: &mut App,
    select: impl Fn(T, &mut Window, &mut App) + 'static,
) -> DropdownMenu {
    let select = std::rc::Rc::new(select);
    let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
        for (text, value) in options {
            let select = select.clone();
            menu = menu.entry(text, None, move |window, cx| {
                select(value.clone(), window, cx)
            });
        }
        menu
    });
    DropdownMenu::new(id, label, menu)
        .style(DropdownStyle::Outlined)
        .trigger_icon(IconName::ChevronDown)
}
