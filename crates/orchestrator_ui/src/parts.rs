use std::rc::Rc;

use gpui::{AnyElement, App, Div, ElementId, SharedString, Window, prelude::*};
use ui::{
    ButtonLike, CommonAnimationExt as _, ContextMenu, IconPosition, PopoverMenu, TintColor,
    prelude::*,
};

pub(crate) fn note(text: impl Into<SharedString>) -> Label {
    Label::new(text).size(LabelSize::Small).color(Color::Muted)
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

pub(crate) fn red_button(id: impl Into<ElementId>, label: impl Into<SharedString>) -> Button {
    side_button(id, label).color(Color::Error)
}

pub(crate) fn inset(cx: &App) -> Div {
    v_flex()
        .w_full()
        .px_3()
        .py_2()
        .gap_1p5()
        .rounded_md()
        .bg(cx.theme().colors().editor_background)
}

/// The border around something that can be filled in.
pub(crate) fn field(cx: &App) -> Div {
    div()
        .w_full()
        .p_2()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border)
        .bg(cx.theme().colors().editor_background)
}

pub(crate) fn line(cx: &App) -> Div {
    div()
        .flex_none()
        .w_full()
        .h_px()
        .bg(cx.theme().colors().border_variant)
}

/// The color of everything that is working, the same in every list.
pub(crate) fn working_color(cx: &App) -> Color {
    Color::Custom(cx.theme().colors().terminal_ansi_cyan)
}

pub(crate) fn spinner(cx: &App) -> AnyElement {
    Icon::new(IconName::LoadCircle)
        .size(IconSize::Small)
        .color(working_color(cx))
        .with_rotate_animation(2)
        .into_any_element()
}

pub(crate) fn chevron() -> Icon {
    Icon::new(IconName::ChevronDown)
        .size(IconSize::XSmall)
        .color(Color::Muted)
}

type Chosen = Rc<dyn Fn(&mut Window, &mut App)>;

pub(crate) struct Choice {
    label: SharedString,
    is_chosen: bool,
    choose: Chosen,
}

impl Choice {
    pub fn new(
        label: impl Into<SharedString>,
        is_chosen: bool,
        choose: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        Self {
            label: label.into(),
            is_chosen,
            choose: Rc::new(choose),
        }
    }
}

/// A list to choose from, as wide as the place it is in.
pub(crate) fn picker(
    id: impl Into<ElementId>,
    value: impl Into<SharedString>,
    choices: Vec<Choice>,
) -> AnyElement {
    let id = id.into();
    let choices = Rc::new(choices);
    PopoverMenu::new(ElementId::from((id.clone(), "menu")))
        .full_width(true)
        .trigger(
            ButtonLike::new(id)
                .full_width()
                .size(ButtonSize::Medium)
                .style(ButtonStyle::Outlined)
                .child(
                    h_flex()
                        .w_full()
                        .gap_2()
                        .justify_between()
                        .child(Label::new(value).truncate())
                        .child(chevron()),
                ),
        )
        .menu(move |window, cx| {
            let choices = choices.clone();
            Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                for choice in choices.iter() {
                    let choose = choice.choose.clone();
                    menu = menu.toggleable_entry(
                        choice.label.clone(),
                        choice.is_chosen,
                        IconPosition::End,
                        None,
                        move |window, cx| choose(window, cx),
                    );
                }
                menu
            }))
        })
        .into_any_element()
}
