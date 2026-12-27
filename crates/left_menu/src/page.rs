use editor::Editor;
use gpui::{AnyElement, App, ClickEvent, Entity, Stateful, prelude::*};
use ui::prelude::*;

pub(crate) const PAGE_WIDTH: Rems = rems(52.);

/// A scrolling page with its content in a centered column.
pub(crate) fn page(id: &'static str, width: Rems, content: impl IntoElement) -> Stateful<Div> {
    div().id(id).size_full().overflow_y_scroll().child(
        v_flex()
            .w_full()
            .max_w(width)
            .mx_auto()
            .px_6()
            .py_8()
            .gap_6()
            .child(content),
    )
}

pub(crate) fn search_field(editor: &Entity<Editor>, cx: &App) -> Div {
    h_flex()
        .h_8()
        .flex_1()
        .min_w_0()
        .px_2()
        .gap_2()
        .border_1()
        .border_color(cx.theme().colors().border)
        .rounded_md()
        .child(
            Icon::new(IconName::MagnifyingGlass)
                .size(IconSize::Small)
                .color(Color::Muted),
        )
        .child(div().flex_1().min_w_0().child(editor.clone()))
}

pub(crate) fn section_label(label: impl Into<SharedString>) -> Label {
    Label::new(label).size(LabelSize::Small).color(Color::Muted)
}

pub(crate) fn card(
    id: impl Into<ElementId>,
    selected: bool,
    cx: &App,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> Stateful<Div> {
    let colors = cx.theme().colors();
    h_flex()
        .id(id)
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(if selected {
            colors.border_focused
        } else {
            colors.border_variant
        })
        .bg(colors.elevated_surface_background)
        .hover(|style| style.bg(colors.element_hover))
        .cursor_pointer()
        .on_click(on_click)
}

pub(crate) fn heading(title: impl Into<SharedString>) -> AnyElement {
    Headline::new(title)
        .size(HeadlineSize::Large)
        .into_any_element()
}
