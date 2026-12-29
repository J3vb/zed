use gpui::{AnyElement, App, Div, ElementId, SharedString, prelude::*};
use ui::{TintColor, prelude::*};

pub(crate) fn card(cx: &App) -> Div {
    let colors = cx.theme().colors();
    v_flex()
        .w_full()
        .p_4()
        .gap_4()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.elevated_surface_background)
}

pub(crate) fn note(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
}

pub(crate) fn title_and_note(
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
) -> Div {
    v_flex()
        .flex_1()
        .min_w_0()
        .child(Label::new(title))
        .child(note(description))
}

pub(crate) fn main_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Tinted(TintColor::Accent))
}

pub(crate) fn side_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Outlined)
}

pub(crate) fn buttons(buttons: impl IntoIterator<Item = Button>) -> Div {
    h_flex().gap_2().flex_wrap().children(buttons)
}

/// Looks like a text field that is filled in.
pub(crate) fn field(text: impl Into<SharedString>, cx: &App) -> Div {
    let colors = cx.theme().colors();
    h_flex()
        .w_full()
        .h_8()
        .px_2()
        .rounded_md()
        .border_1()
        .border_color(colors.border)
        .bg(colors.editor_background)
        .child(Label::new(text).size(LabelSize::Small).buffer_font(cx))
}

pub(crate) fn labeled_field(
    label: impl Into<SharedString>,
    text: impl Into<SharedString>,
    cx: &App,
) -> Div {
    v_flex().gap_1().child(note(label)).child(field(text, cx))
}

/// A darker area inside a card, for lists.
pub(crate) fn inset(cx: &App) -> Div {
    v_flex()
        .w_full()
        .px_3()
        .py_2()
        .gap_1p5()
        .rounded_md()
        .bg(cx.theme().colors().editor_background)
}

pub(crate) fn status_row(
    icon: IconName,
    color: Color,
    title: impl Into<SharedString>,
    description: impl Into<SharedString>,
) -> Div {
    h_flex()
        .gap_3()
        .child(Icon::new(icon).size(IconSize::Small).color(color))
        .child(title_and_note(title, description))
}

pub(crate) fn line(cx: &App) -> AnyElement {
    div()
        .w_full()
        .h_px()
        .bg(cx.theme().colors().border_variant)
        .into_any_element()
}

/// The color of everything that is working, the same in every list.
pub(crate) fn working_color(cx: &App) -> Color {
    Color::Custom(cx.theme().colors().terminal_ansi_cyan)
}

pub(crate) fn picker(id: impl Into<ElementId>, value: impl Into<SharedString>) -> Button {
    side_button(id, value).end_icon(
        Icon::new(IconName::ChevronDown)
            .size(IconSize::XSmall)
            .color(Color::Muted),
    )
}

/// A picker as wide as the field above or below it.
pub(crate) fn wide_picker(value: impl Into<SharedString>, cx: &App) -> Div {
    h_flex()
        .w_full()
        .h_8()
        .px_2()
        .justify_between()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border)
        .bg(cx.theme().colors().editor_background)
        .child(Label::new(value))
        .child(
            Icon::new(IconName::ChevronDown)
                .size(IconSize::XSmall)
                .color(Color::Muted),
        )
}

pub(crate) fn text_area(text: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .w_full()
        .min_h_16()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border)
        .bg(cx.theme().colors().editor_background)
        .child(Label::new(text).buffer_font(cx))
}
