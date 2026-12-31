//! The page "Skills" in the left menu.

use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, FontWeight, Render, Subscription,
    Window, prelude::*,
};
use my_pcs_ui::{buttons, card, main_button, note, side_button};
use ui::{ContextMenu, DropdownMenu, DropdownStyle, Switch, ToggleState, prelude::*};
use workspace::Workspace;

use crate::store::{
    Line, LineKind, Permission, Skill, SkillSettings, Skills, Version, Waiting, WaitingReason,
};

#[derive(Clone, PartialEq)]
pub(crate) enum View {
    All,
    Skill(String),
    Waiting(usize),
    Settings,
}

pub struct SkillsPage {
    focus_handle: FocusHandle,
    skills: Entity<Skills>,
    view: View,
    _subscription: Subscription,
}

impl Focusable for SkillsPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

pub(crate) fn title_row(icon: IconName, color: Color, title: impl Into<SharedString>) -> Div {
    h_flex()
        .gap_2()
        .child(Icon::new(icon).size(IconSize::Small).color(color))
        .child(Label::new(title).weight(FontWeight::SEMIBOLD))
}

/// The text of a skill, with what is different in color.
pub(crate) fn lines(lines: &[Line], cx: &App) -> AnyElement {
    let colors = cx.theme().colors();
    let status = cx.theme().status();
    v_flex()
        .py_1p5()
        .rounded_md()
        .border_1()
        .border_color(colors.border_variant)
        .bg(colors.editor_background)
        .children(lines.iter().map(|line| {
            let (sign, color, background) = match line.kind {
                LineKind::Same => ("", Color::Default, None),
                LineKind::Added => ("+", Color::Created, Some(status.created_background)),
                LineKind::Removed => ("-", Color::Deleted, Some(status.deleted_background)),
            };
            h_flex()
                .items_start()
                .px_3()
                .py_0p5()
                .gap_2()
                .when_some(background, |this, background| this.bg(background))
                .child(
                    div()
                        .w_2()
                        .flex_none()
                        .child(Label::new(sign).color(color).buffer_font(cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(line.text.clone()).color(color).buffer_font(cx)),
                )
        }))
        .into_any_element()
}

fn heading(title: impl Into<SharedString>, explanation: impl Into<SharedString>) -> Div {
    v_flex()
        .gap_1()
        .child(Headline::new(title).size(HeadlineSize::Large))
        .child(Label::new(explanation).color(Color::Muted))
}

/// A titled list with a line between the rows.
fn group(title: &'static str, color: Color, rows: Vec<AnyElement>, cx: &App) -> Option<Div> {
    if rows.is_empty() {
        return None;
    }
    let border = cx.theme().colors().border_variant;
    Some(
        v_flex()
            .gap_2()
            .child(Label::new(title).weight(FontWeight::SEMIBOLD).color(color))
            .child(
                v_flex()
                    .rounded_md()
                    .border_1()
                    .border_color(border)
                    .children(rows.into_iter().enumerate().map(|(index, row)| {
                        div()
                            .when(index > 0, |this| this.border_t_1().border_color(border))
                            .child(row)
                    })),
            ),
    )
}

fn made_for(skill: &Skill) -> String {
    let place = skill.project.as_deref().unwrap_or("all projects");
    if skill.is_made_by_zed {
        format!("Made by Zed for {place}")
    } else {
        format!("Written by you, for {place}")
    }
}

fn times_used(times: usize) -> String {
    match times {
        0 => "Not used yet".into(),
        1 => "Used once".into(),
        times => format!("Used {times} times"),
    }
}

impl SkillsPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_none() {
            Self::open_view(workspace, View::All, window, cx);
        }
    }

    pub(crate) fn open_view(
        workspace: &mut Workspace,
        view: View,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(page) = workspace.page::<Self>() {
            page.update(cx, |page, cx| page.show(view, cx));
            return;
        }
        let Some(skills) = crate::skills(cx) else {
            return;
        };
        let page = cx.new(|cx| Self {
            focus_handle: cx.focus_handle(),
            _subscription: cx.observe(&skills, |_, _, cx| cx.notify()),
            skills,
            view,
        });
        workspace.show_page(page, window, cx);
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.view = view;
        cx.notify();
    }

    fn back(&self, cx: &Context<Self>) -> AnyElement {
        h_flex()
            .child(
                Button::new("all-skills", "Skills")
                    .color(Color::Muted)
                    .start_icon(
                        Icon::new(IconName::ArrowLeft)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.show(View::All, cx))),
            )
            .into_any_element()
    }

    fn set_on(&mut self, name: &str, is_on: bool, cx: &mut Context<Self>) {
        self.skills.update(cx, |skills, cx| {
            if let Some(skill) = skills.skills.iter_mut().find(|skill| skill.name == name) {
                skill.is_on = is_on;
            }
            cx.notify();
        });
    }

    fn finish_waiting(&mut self, index: usize, cx: &mut Context<Self>) {
        self.skills.update(cx, |skills, cx| {
            if index < skills.waiting.len() {
                skills.waiting.remove(index);
            }
            cx.notify();
        });
        self.show(View::All, cx);
    }

    fn render_skill_row(&self, skill: &Skill, cx: &Context<Self>) -> AnyElement {
        let name = skill.name.clone();
        let column = |width: f32, text: String, color: Color| {
            div()
                .w(rems(width))
                .flex_none()
                .child(Label::new(text).color(color).truncate())
        };
        h_flex()
            .id(SharedString::from(format!("skill-{name}")))
            .px_4()
            .py_2p5()
            .gap_4()
            .cursor_pointer()
            .hover(|this| this.bg(cx.theme().colors().element_hover))
            .on_click(cx.listener({
                let name = name.clone();
                move |this, _, _, cx| this.show(View::Skill(name.clone()), cx)
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(name.clone()).weight(FontWeight::SEMIBOLD))
                    .child(note(skill.description.clone()).truncate()),
            )
            .child(column(
                7.5,
                skill
                    .project
                    .clone()
                    .unwrap_or_else(|| "All projects".into()),
                Color::Muted,
            ))
            .child(column(7., times_used(skill.times_used), Color::Muted))
            .child(column(
                9.,
                if skill.is_on {
                    skill.last_change.clone()
                } else {
                    "Turned off".into()
                },
                if skill.is_on && skill.is_just_changed {
                    Color::Accent
                } else {
                    Color::Muted
                },
            ))
            .child(
                Switch::new(
                    SharedString::from(format!("switch-{name}")),
                    skill.is_on.into(),
                )
                .aria_label(format!("Use {name}"))
                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                    cx.stop_propagation();
                    this.set_on(&name, *state == ToggleState::Selected, cx);
                })),
            )
            .into_any_element()
    }

    fn render_all(&self, cx: &Context<Self>) -> AnyElement {
        let skills = self.skills.read(cx);
        let waiting = skills
            .waiting
            .iter()
            .enumerate()
            .map(|(index, waiting)| {
                let (explanation, label) = match waiting.reason {
                    WaitingReason::ChangeToOwnSkill => (
                        "Zed wants to change a skill that you wrote",
                        "Look at the change",
                    ),
                    WaitingReason::TextFromOthers => (
                        "New skill from a chat that read a web page",
                        "Read it first",
                    ),
                };
                h_flex()
                    .px_4()
                    .py_2p5()
                    .gap_4()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(waiting.name.clone()).weight(FontWeight::SEMIBOLD))
                            .child(note(explanation)),
                    )
                    .child(main_button(("waiting", index), label).on_click(
                        cx.listener(move |this, _, _, cx| this.show(View::Waiting(index), cx)),
                    ))
                    .into_any_element()
            })
            .collect();
        let rows = |is_made_by_zed: bool| {
            skills
                .skills
                .iter()
                .filter(|skill| skill.is_made_by_zed == is_made_by_zed)
                .map(|skill| self.render_skill_row(skill, cx))
                .collect()
        };
        v_flex()
            .gap_6()
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(heading(
                        "Skills",
                        "How your agents do things. The same list on your laptop and desktop.",
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(side_button("new-skill", "New skill"))
                            .child(side_button("skill-settings", "Settings").on_click(
                                cx.listener(|this, _, _, cx| this.show(View::Settings, cx)),
                            )),
                    ),
            )
            .children(group("Needs your input", Color::Warning, waiting, cx))
            .children(group("Made by Zed", Color::Default, rows(true), cx))
            .children(group("Yours", Color::Default, rows(false), cx))
            .into_any_element()
    }

    fn render_versions(&self, versions: &[Version], cx: &Context<Self>) -> AnyElement {
        let count = versions.len();
        v_flex()
            .w(rems(19.))
            .flex_none()
            .child(Label::new("Versions").weight(FontWeight::SEMIBOLD))
            .children(versions.iter().enumerate().map(|(index, version)| {
                h_flex()
                    .py_2()
                    .gap_2()
                    .items_start()
                    .border_b_1()
                    .border_color(cx.theme().colors().border_variant)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(Label::new(format!("Version {}", count - index)))
                            .child(note(version.change.clone()))
                            .child(note(version.result.clone())),
                    )
                    .child(if index == 0 {
                        Label::new("In use")
                            .color(Color::Success)
                            .into_any_element()
                    } else {
                        side_button(("use-version", index), "Use this").into_any_element()
                    })
            }))
            .into_any_element()
    }

    fn render_skill(&self, skill: &Skill, cx: &Context<Self>) -> AnyElement {
        let name = skill.name.clone();
        let is_on = skill.is_on;
        let part = |label: &'static str, content: AnyElement| {
            v_flex().gap_1().child(note(label)).child(content)
        };
        v_flex()
            .gap_6()
            .child(self.back(cx))
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(heading(skill.name.clone(), made_for(skill)))
                    .child(buttons([
                        side_button("edit-skill", "Edit"),
                        side_button("turn-off-skill", if is_on { "Turn off" } else { "Turn on" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_on(&name, !is_on, cx);
                            })),
                        side_button("delete-skill", "Delete").color(Color::Error),
                    ])),
            )
            .child(
                h_flex()
                    .items_start()
                    .gap_8()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_4()
                            .child(part(
                                "When agents use it",
                                Label::new(skill.when.clone()).into_any_element(),
                            ))
                            .child(part("What they do", lines(&skill.steps, cx)))
                            .when(!skill.learned_from.is_empty(), |this| {
                                this.child(part(
                                    "Learned from",
                                    h_flex()
                                        .flex_wrap()
                                        .gap_x_4()
                                        .children(skill.learned_from.iter().map(|chat| {
                                            Label::new(chat.clone()).color(Color::Accent)
                                        }))
                                        .into_any_element(),
                                ))
                            }),
                    )
                    .when(!skill.versions.is_empty(), |this| {
                        this.child(self.render_versions(&skill.versions, cx))
                    }),
            )
            .into_any_element()
    }

    fn render_waiting(&self, index: usize, waiting: &Waiting, cx: &Context<Self>) -> AnyElement {
        let finish = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
            this.finish_waiting(index, cx);
        });
        let finish = std::rc::Rc::new(finish);
        let finishes = |button: Button| {
            let finish = finish.clone();
            button.on_click(move |event, window, cx| finish(event, window, cx))
        };
        let (subtitle, title, icon, actions) = match waiting.reason {
            WaitingReason::ChangeToOwnSkill => (
                "Written by you, for all projects",
                "Zed wants to change this skill",
                IconName::Sparkle,
                vec![
                    finishes(main_button("accept", "Accept")),
                    side_button("edit-first", "Edit first"),
                    finishes(side_button("keep-mine", "Keep mine")),
                ],
            ),
            WaitingReason::TextFromOthers => {
                let mut actions = Vec::new();
                if let Some(label) = waiting.accept.clone() {
                    actions.push(finishes(main_button("save-part", label)));
                }
                actions.push(finishes(side_button("save-all", "Save all of it")));
                actions.push(finishes(
                    side_button("throw-away", "Throw away").color(Color::Error),
                ));
                (
                    "New, not in use yet",
                    "Read this skill before agents use it",
                    IconName::Warning,
                    actions,
                )
            }
        };
        v_flex()
            .gap_6()
            .child(self.back(cx))
            .child(heading(waiting.name.clone(), subtitle))
            .child(
                card(cx)
                    .child(title_row(icon, Color::Warning, title))
                    .child(Label::new(waiting.explanation.clone()))
                    .child(lines(&waiting.lines, cx))
                    .children(
                        waiting
                            .warning
                            .clone()
                            .map(|warning| Label::new(warning).color(Color::Warning)),
                    )
                    .child(buttons(actions)),
            )
            .into_any_element()
    }

    fn permission_menu(
        &self,
        id: &'static str,
        current: Permission,
        set: fn(&mut SkillSettings, Permission),
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let skills = self.skills.clone();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for permission in Permission::ALL {
                let skills = skills.clone();
                menu = menu.toggleable_entry(
                    permission.label(),
                    permission == current,
                    IconPosition::End,
                    None,
                    move |_, cx| {
                        skills.update(cx, |skills, cx| {
                            set(&mut skills.settings, permission);
                            cx.notify();
                        });
                    },
                );
            }
            menu
        });
        DropdownMenu::new(id, current.label(), menu)
            .style(DropdownStyle::Outlined)
            .into_any_element()
    }

    fn render_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.skills.read(cx).settings;
        let model = self.skills.read(cx).local_model.clone();
        let new_skills = self.permission_menu(
            "new-skills",
            settings.new_skills,
            |settings, permission| settings.new_skills = permission,
            window,
            cx,
        );
        let improve = self.permission_menu(
            "improve-skills",
            settings.improve,
            |settings, permission| settings.improve = permission,
            window,
            cx,
        );
        let model_menu = ContextMenu::build(window, cx, {
            let model = model.clone();
            move |menu, _, _| menu.toggleable_entry(model, true, IconPosition::End, None, |_, _| {})
        });
        let model = DropdownMenu::new("skill-model", model, model_menu)
            .style(DropdownStyle::Outlined)
            .into_any_element();
        let always = || {
            Label::new("Always asks")
                .color(Color::Muted)
                .into_any_element()
        };
        let share = Switch::new("share-skills", settings.share_with_agents.into())
            .aria_label("Also give skills to Claude and ChatGPT")
            .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                let is_on = *state == ToggleState::Selected;
                this.skills.update(cx, |skills, cx| {
                    skills.settings.share_with_agents = is_on;
                    cx.notify();
                });
            }))
            .into_any_element();
        let border = cx.theme().colors().border_variant;
        let row = |title: &'static str, explanation: &'static str, control: AnyElement| {
            h_flex()
                .py_3()
                .gap_8()
                .border_b_1()
                .border_color(border)
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .child(Label::new(title).weight(FontWeight::SEMIBOLD))
                        .child(note(explanation)),
                )
                .child(control)
        };
        v_flex()
            .gap_6()
            .child(self.back(cx))
            .child(heading("Skill settings", "What Zed may do by itself."))
            .child(
                v_flex()
                    .child(row(
                        "New skills",
                        "After 2 chats with the same kind of work, or when you say \"remember how to do this\".",
                        new_skills,
                    ))
                    .child(row(
                        "Improve skills made by Zed",
                        "When you correct an agent, or when a step fails and another way works.",
                        improve,
                    ))
                    .child(row(
                        "Improve skills you wrote",
                        "Also skills that are part of a project on GitHub.",
                        always(),
                    ))
                    .child(row(
                        "Skills from chats that read text from others",
                        "Web pages, pull request comments and files from outside.",
                        always(),
                    ))
                    .child(row(
                        "Model that looks back at chats",
                        "Works when no other chat needs it. Never uses a paid plan unless you pick one here.",
                        model,
                    ))
                    .child(row(
                        "Also give skills to Claude and ChatGPT",
                        "They get the same skills in their chats in Zed.",
                        share,
                    )),
            )
            .into_any_element()
    }
}

impl Render for SkillsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let content = match self.view.clone() {
            View::Settings => self.render_settings(window, cx),
            View::Skill(name) => {
                let skills = self.skills.read(cx);
                match skills.skills.iter().find(|skill| skill.name == name) {
                    Some(skill) => self.render_skill(skill, cx),
                    None => self.render_all(cx),
                }
            }
            View::Waiting(index) => match self.skills.read(cx).waiting.get(index) {
                Some(waiting) => self.render_waiting(index, waiting, cx),
                None => self.render_all(cx),
            },
            View::All => self.render_all(cx),
        };
        div()
            .id("skills")
            .track_focus(&self.focus_handle)
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(64.))
                    .mx_auto()
                    .px_6()
                    .py_8()
                    .child(content),
            )
    }
}
