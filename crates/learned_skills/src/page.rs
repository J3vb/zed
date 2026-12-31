//! The page "Skills" in the left menu.

use std::path::PathBuf;

use chrono::{TimeDelta, Utc};
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, FocusHandle, Focusable, FontWeight, Render,
    Subscription, Task, Window, prelude::*,
};
use my_pcs_ui::{buttons, card, main_button, note, side_button};
use ui::{ContextMenu, DropdownMenu, DropdownStyle, Switch, ToggleState, prelude::*};
use workspace::Workspace;

use crate::{
    edit_skill::{EditEvent, EditSkill},
    learn::{risky_steps, without_lines},
    models,
    skills::{OwnSkill, Skills},
    store::{
        Cause, ChatLink, Content, Line, LineKind, Permission, Skill, SkillSettings, Target,
        Waiting, WaitingReason, changed_lines, own_key, plain_lines,
    },
    texts::{ago, sentence, times_used},
};

#[derive(Clone, PartialEq)]
pub(crate) enum View {
    All,
    /// By id.
    Skill(String),
    /// A file of the person or of a project.
    Own(PathBuf),
    /// By id.
    Waiting(String),
    Settings,
}

/// What the form is for.
#[derive(Clone)]
enum Editing {
    Skill(String),
    Own { path: PathBuf, before: String },
    Waiting(String),
}

pub struct SkillsPage {
    focus_handle: FocusHandle,
    skills: Entity<Skills>,
    view: View,
    form: Option<(Editing, Entity<EditSkill>, Subscription)>,
    /// The steps of the file that is shown.
    own_steps: Option<(PathBuf, String)>,
    is_deleting: bool,
    problem: Option<String>,
    reading: Task<()>,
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
    match &skill.project {
        Some(project) => format!("Made by Zed for {}", project.name),
        None => "Made by Zed for all projects".into(),
    }
}

fn last_change(skill: &Skill) -> (String, bool) {
    let now = Utc::now();
    let Some(version) = skill.version() else {
        return (String::new(), false);
    };
    let is_new = now - version.made_at < TimeDelta::days(1);
    let ago = ago(version.made_at, now);
    match version.cause {
        Cause::First => (format!("Made {ago}"), is_new),
        Cause::EditedByPerson => ("Changed by you".into(), false),
        Cause::Correction | Cause::FailedStep => (format!("Improved {ago}"), is_new),
    }
}

struct Row {
    id: String,
    name: String,
    description: String,
    project: String,
    times_used: u32,
    last_change: String,
    is_just_changed: bool,
    is_on: bool,
    view: View,
}

fn part(label: &'static str, content: AnyElement) -> Div {
    v_flex().gap_1().child(note(label)).child(content)
}

/// In the list, and on the button next to it.
pub(crate) fn waiting_line(waiting: &Waiting) -> (&'static str, &'static str) {
    let is_new = matches!(waiting.target, Target::New { .. });
    match (waiting.reason, is_new) {
        (WaitingReason::TextFromOthers, true) => (
            "New skill from a chat that read text from others",
            "Read it first",
        ),
        (WaitingReason::TextFromOthers, false) => (
            "A change from a chat that read text from others",
            "Read it first",
        ),
        (_, true) => ("Zed wants to save a new skill", "Look at it"),
        (WaitingReason::ChangeToOwnSkill, false) => (
            "Zed wants to change a skill that you wrote",
            "Look at the change",
        ),
        (WaitingReason::AskFirst, false) => {
            ("Zed wants to change this skill", "Look at the change")
        }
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
        skills.update(cx, |skills, cx| skills.read_own_skills(cx));
        let page = cx.new(|cx| {
            let mut page = Self {
                focus_handle: cx.focus_handle(),
                _subscription: cx.observe(&skills, |_, _, cx| cx.notify()),
                skills,
                view: View::All,
                form: None,
                own_steps: None,
                is_deleting: false,
                problem: None,
                reading: Task::ready(()),
            };
            page.show(view, cx);
            page
        });
        workspace.show_page(page, window, cx);
    }

    fn show(&mut self, view: View, cx: &mut Context<Self>) {
        self.skills.update(cx, |skills, _| skills.problem = None);
        self.form = None;
        self.is_deleting = false;
        self.problem = None;
        if let View::Own(path) = &view {
            self.read_steps(path.clone(), cx);
        }
        self.view = view;
        cx.notify();
    }

    fn read_steps(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.own_steps = None;
        let steps = self.skills.read(cx).own_steps(path.clone(), cx);
        self.reading = cx.spawn(async move |this, cx| {
            let steps = steps.await;
            this.update(cx, |this, cx| {
                match steps {
                    Ok(steps) => this.own_steps = Some((path, steps)),
                    Err(error) => this.problem = Some(sentence(&error)),
                }
                cx.notify();
            })
            .ok();
        });
    }

    fn edit(
        &mut self,
        editing: Editing,
        name: String,
        content: Content,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let has_only_steps = match &editing {
            Editing::Skill(_) => false,
            Editing::Own { .. } => true,
            Editing::Waiting(id) => self
                .skills
                .read(cx)
                .store()
                .waiting
                .get(id)
                .is_some_and(|waiting| matches!(waiting.target, Target::Own { .. })),
        };
        let form = cx.new(|cx| EditSkill::new(name, content, has_only_steps, window, cx));
        let subscription = cx.subscribe_in(&form, window, |this, _, event, window, cx| {
            if let EditEvent::Save(content) = event {
                this.save_edit(content.clone(), cx);
            }
            this.form = None;
            this.focus_handle.focus(window, cx);
            cx.notify();
        });
        self.form = Some((editing, form, subscription));
        cx.notify();
    }

    fn save_edit(&mut self, content: Content, cx: &mut Context<Self>) {
        let Some((editing, _, _)) = &self.form else {
            return;
        };
        match editing.clone() {
            Editing::Skill(id) => self
                .skills
                .update(cx, |skills, cx| skills.edit(&id, content, cx)),
            Editing::Own { path, before } => {
                self.own_steps = Some((path.clone(), content.steps.clone()));
                self.skills.update(cx, |skills, cx| {
                    skills.edit_own(&path, before, content.steps, cx)
                });
            }
            Editing::Waiting(id) => {
                self.skills
                    .update(cx, |skills, cx| skills.accept(&id, content, cx));
                self.view = View::All;
            }
        }
    }

    fn open_chat(&mut self, chat: ChatLink, window: &mut Window, cx: &mut Context<Self>) {
        self.problem = None;
        let opening = scheduled_tasks::open_chat(chat.session, window, cx);
        cx.spawn(async move |this, cx| {
            if let Err(error) = opening.await {
                this.update(cx, |this, cx| {
                    this.problem = Some(sentence(&error));
                    cx.notify();
                })
                .ok();
            }
        })
        .detach();
    }

    /// Only after a second click.
    fn delete(&mut self, cx: &mut Context<Self>) {
        if !self.is_deleting {
            self.is_deleting = true;
            cx.notify();
            return;
        }
        match self.view.clone() {
            View::Skill(id) => self.skills.update(cx, |skills, cx| skills.delete(&id, cx)),
            View::Own(path) => self
                .skills
                .update(cx, |skills, cx| skills.delete_own(&path, cx)),
            View::All | View::Waiting(_) | View::Settings => {}
        }
        self.show(View::All, cx);
    }

    fn delete_button(&self, cx: &Context<Self>) -> Button {
        let label = if self.is_deleting {
            "Click again to delete"
        } else {
            "Delete"
        };
        side_button("delete-skill", label)
            .color(Color::Error)
            .on_click(cx.listener(|this, _, _, cx| this.delete(cx)))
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

    fn set_on(&mut self, view: &View, is_on: bool, cx: &mut Context<Self>) {
        self.skills.update(cx, |skills, cx| match view {
            View::Skill(id) => skills.set_on(id, is_on, cx),
            View::Own(path) => skills.set_own_on(path, is_on, cx),
            View::All | View::Waiting(_) | View::Settings => {}
        });
    }

    fn render_skill_row(&self, row: Row, cx: &Context<Self>) -> AnyElement {
        let column = |width: f32, text: String, color: Color| {
            div()
                .w(rems(width))
                .flex_none()
                .child(Label::new(text).color(color).truncate())
        };
        let view = row.view.clone();
        h_flex()
            .id(SharedString::from(format!("skill-{}", row.id)))
            .px_4()
            .py_2p5()
            .gap_4()
            .cursor_pointer()
            .hover(|this| this.bg(cx.theme().colors().element_hover))
            .on_click(cx.listener({
                let view = view.clone();
                move |this, _, _, cx| this.show(view.clone(), cx)
            }))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(Label::new(row.name.clone()).weight(FontWeight::SEMIBOLD))
                    .child(note(row.description).truncate()),
            )
            .child(column(7.5, row.project, Color::Muted))
            .child(column(7., times_used(row.times_used), Color::Muted))
            .child(column(
                9.,
                if row.is_on {
                    row.last_change
                } else {
                    "Turned off".into()
                },
                if row.is_on && row.is_just_changed {
                    Color::Accent
                } else {
                    Color::Muted
                },
            ))
            .child(
                Switch::new(
                    SharedString::from(format!("switch-{}", row.id)),
                    row.is_on.into(),
                )
                .aria_label(format!("Use {}", row.name))
                .on_click(cx.listener(move |this, state: &ToggleState, _, cx| {
                    cx.stop_propagation();
                    this.set_on(&view, *state == ToggleState::Selected, cx);
                })),
            )
            .into_any_element()
    }

    fn render_all(&self, cx: &Context<Self>) -> AnyElement {
        let skills = self.skills.read(cx);
        let store = skills.store();
        let waiting: Vec<AnyElement> = store
            .open_waiting()
            .into_iter()
            .enumerate()
            .map(|(index, waiting)| {
                let id = waiting.id.clone();
                let (explanation, label) = waiting_line(waiting);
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
                        cx.listener(move |this, _, _, cx| this.show(View::Waiting(id.clone()), cx)),
                    ))
                    .into_any_element()
            })
            .collect();
        let made_by_zed: Vec<AnyElement> = store
            .listed()
            .into_iter()
            .map(|skill| {
                let (last_change, is_just_changed) = last_change(skill);
                let row = Row {
                    id: skill.id.clone(),
                    name: skill.name.clone(),
                    description: skill.content().description,
                    project: skill
                        .project
                        .as_ref()
                        .map_or_else(|| "All projects".into(), |project| project.name.clone()),
                    times_used: store.times_skill_used(skill),
                    last_change,
                    is_just_changed,
                    is_on: skill.is_on,
                    view: View::Skill(skill.id.clone()),
                };
                self.render_skill_row(row, cx)
            })
            .collect();
        let own: Vec<AnyElement> = skills
            .own_skills()
            .iter()
            .map(|skill| {
                let row = Row {
                    id: skill.path.to_string_lossy().into_owned(),
                    name: skill.name.clone(),
                    description: skill.summary.clone(),
                    project: skill
                        .project
                        .clone()
                        .unwrap_or_else(|| "All projects".into()),
                    times_used: store.times_used(&own_key(&skill.name)),
                    last_change: String::new(),
                    is_just_changed: false,
                    is_on: skill.is_on,
                    view: View::Own(skill.path.clone()),
                };
                self.render_skill_row(row, cx)
            })
            .collect();
        let is_empty = waiting.is_empty() && made_by_zed.is_empty() && own.is_empty();
        v_flex()
            .gap_6()
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .gap_4()
                    .child(heading(
                        "Skills",
                        "How your agents do things. What Zed makes is the same on your laptop and desktop.",
                    ))
                    .child(
                        h_flex()
                            .flex_none()
                            .gap_2()
                            .child(side_button("new-skill", "New skill").on_click(
                                |_, window, cx| {
                                    window.dispatch_action(
                                        Box::new(zed_actions::assistant::OpenSkillCreator),
                                        cx,
                                    );
                                },
                            ))
                            .child(side_button("skill-settings", "Settings").on_click(
                                cx.listener(|this, _, _, cx| this.show(View::Settings, cx)),
                            )),
                    ),
            )
            .when(is_empty, |this| {
                this.child(Label::new(
                    "No skills yet. Zed makes one after 2 chats with the same kind of work, or \
                     when you say \"remember how to do this\".",
                ))
            })
            .children(group("Needs your input", Color::Warning, waiting, cx))
            .children(group("Made by Zed", Color::Default, made_by_zed, cx))
            .children(group("Yours", Color::Default, own, cx))
            .into_any_element()
    }

    fn render_versions(&self, skill: &Skill, cx: &Context<Self>) -> AnyElement {
        let now = Utc::now();
        let store = self.skills.read(cx).store();
        let count = skill.versions.len();
        v_flex()
            .w(rems(19.))
            .flex_none()
            .child(Label::new("Versions").weight(FontWeight::SEMIBOLD))
            .children(
                skill
                    .versions
                    .iter()
                    .rev()
                    .enumerate()
                    .map(|(index, version)| {
                        let times = store.times_used(&version.id);
                        let corrections = skill
                            .versions
                            .iter()
                            .filter(|next| {
                                next.based_on.as_ref() == Some(&version.id)
                                    && next.cause == Cause::Correction
                            })
                            .count();
                        let mut result = if times == 0 {
                            format!("{}, not used yet", ago(version.made_at, now))
                        } else {
                            times_used(times)
                        };
                        match corrections {
                            0 => {}
                            1 => result.push_str(", corrected once"),
                            times => result.push_str(&format!(", corrected {times} times")),
                        }
                        let use_it = cx.listener({
                            let (skill, version) = (skill.id.clone(), version.id.clone());
                            move |this: &mut Self, _: &ClickEvent, _, cx| {
                                this.skills.update(cx, |skills, cx| {
                                    skills.use_version(&skill, version.clone(), cx)
                                });
                            }
                        });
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
                                    .child(note(result)),
                            )
                            .child(if version.id == skill.in_use {
                                Label::new("In use")
                                    .color(Color::Success)
                                    .into_any_element()
                            } else {
                                side_button(("use-version", index), "Use this")
                                    .on_click(use_it)
                                    .into_any_element()
                            })
                    }),
            )
            .into_any_element()
    }

    fn render_skill(&self, skill: &Skill, cx: &Context<Self>) -> AnyElement {
        let (id, is_on, content) = (skill.id.clone(), skill.is_on, skill.content());
        let (_, is_just_changed) = last_change(skill);
        let before = skill
            .before(&skill.in_use)
            .filter(|_| is_just_changed)
            .map(|before| before.content.steps.clone());
        let steps = match before {
            Some(before) => changed_lines(&before, &content.steps),
            None => plain_lines(&content.steps),
        };
        let edit = cx.listener({
            let (id, name, content) = (id.clone(), skill.name.clone(), content.clone());
            move |this: &mut Self, _: &ClickEvent, window, cx| {
                this.edit(
                    Editing::Skill(id.clone()),
                    name.clone(),
                    content.clone(),
                    window,
                    cx,
                );
            }
        });
        let when = if content.when.is_empty() {
            content.description
        } else {
            content.when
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
                        side_button("edit-skill", "Edit").on_click(edit),
                        side_button("turn-off-skill", if is_on { "Turn off" } else { "Turn on" })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.set_on(&View::Skill(id.clone()), !is_on, cx);
                            })),
                        self.delete_button(cx),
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
                                Label::new(when).into_any_element(),
                            ))
                            .child(part("What they do", lines(&steps, cx)))
                            .when(!skill.learned_from.is_empty(), |this| {
                                this.child(part(
                                    "Learned from",
                                    h_flex()
                                        .flex_wrap()
                                        .gap_x_4()
                                        .ml_neg_1()
                                        .children(skill.learned_from.iter().enumerate().map(
                                            |(index, chat)| {
                                                let title = chat.title.clone();
                                                let chat = chat.clone();
                                                Button::new(("chat", index), title)
                                                    .color(Color::Accent)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.open_chat(
                                                                chat.clone(),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            },
                                        ))
                                        .into_any_element(),
                                ))
                            }),
                    )
                    .child(self.render_versions(skill, cx)),
            )
            .into_any_element()
    }

    fn render_own(&self, skill: &OwnSkill, cx: &Context<Self>) -> AnyElement {
        let steps = self
            .own_steps
            .as_ref()
            .filter(|(path, _)| *path == skill.path)
            .map(|(_, steps)| steps.clone());
        let (path, is_on) = (skill.path.clone(), skill.is_on);
        let mut actions = Vec::new();
        if let Some(steps) = steps.clone() {
            let (path, name) = (path.clone(), skill.name.clone());
            actions.push(side_button("edit-skill", "Edit").on_click(cx.listener(
                move |this, _, window, cx| {
                    let editing = Editing::Own {
                        path: path.clone(),
                        before: steps.clone(),
                    };
                    let content = Content {
                        steps: steps.clone(),
                        ..Default::default()
                    };
                    this.edit(editing, name.clone(), content, window, cx);
                },
            )));
        }
        actions.push(
            side_button("turn-off-skill", if is_on { "Turn off" } else { "Turn on" }).on_click(
                cx.listener(move |this, _, _, cx| {
                    this.set_on(&View::Own(path.clone()), !is_on, cx);
                }),
            ),
        );
        actions.push(self.delete_button(cx));
        let made_for = match &skill.project {
            Some(project) => format!("Part of the project {project}"),
            None => "Written by you, for all projects".into(),
        };
        v_flex()
            .gap_6()
            .child(self.back(cx))
            .child(
                h_flex()
                    .items_start()
                    .justify_between()
                    .child(heading(skill.name.clone(), made_for))
                    .child(buttons(actions)),
            )
            .child(part(
                "When agents use it",
                Label::new(skill.summary.clone()).into_any_element(),
            ))
            .children(steps.map(|steps| part("What they do", lines(&plain_lines(&steps), cx))))
            .into_any_element()
    }

    fn accept_button(
        &self,
        id: &'static str,
        label: impl Into<SharedString>,
        is_main: bool,
        waiting: &Waiting,
        content: Content,
        cx: &Context<Self>,
    ) -> Button {
        let waiting = waiting.id.clone();
        let button = if is_main {
            main_button(id, label)
        } else {
            side_button(id, label)
        };
        button.on_click(cx.listener(move |this, _, _, cx| {
            this.show(View::All, cx);
            this.skills.update(cx, |skills, cx| {
                skills.accept(&waiting, content.clone(), cx)
            });
        }))
    }

    fn render_waiting(&self, waiting: &Waiting, cx: &Context<Self>) -> AnyElement {
        let skills = self.skills.read(cx);
        let store = skills.store();
        let content = waiting.content.clone();
        let (subtitle, before) = match &waiting.target {
            Target::New { project } => (
                match project {
                    Some(project) => format!("New, not in use yet, for {}", project.name),
                    None => "New, not in use yet".into(),
                },
                None,
            ),
            Target::MadeByZed { skill } => match store.skills.get(skill) {
                Some(skill) => (made_for(skill), Some(skill.content().steps)),
                None => ("Made by Zed".into(), None),
            },
            Target::Own { before, .. } => ("Written by you".into(), Some(before.clone())),
        };
        let is_new = matches!(waiting.target, Target::New { .. });
        let mut shown = match &before {
            Some(before) => changed_lines(before, &content.steps),
            None => plain_lines(&content.steps),
        };
        let is_from_others = waiting.reason == WaitingReason::TextFromOthers;
        let risky = if is_from_others {
            risky_steps(&content.steps)
        } else {
            Vec::new()
        };
        if is_new {
            for line in &risky {
                if let Some(line) = shown.get_mut(*line) {
                    line.kind = LineKind::Removed;
                }
            }
        }
        let on_other_pc = match &waiting.target {
            Target::Own { pc, .. } if *pc != skills.this_pc(cx) => Some(*pc),
            _ => None,
        };
        let refuse = |id: &'static str, label: &'static str| {
            let waiting = waiting.id.clone();
            side_button(id, label).on_click(cx.listener(move |this, _, _, cx| {
                this.skills
                    .update(cx, |skills, cx| skills.refuse(&waiting, cx));
                this.show(View::All, cx);
            }))
        };
        let edit_first = side_button("edit-first", "Edit first").on_click(cx.listener({
            let (id, name, content) = (waiting.id.clone(), waiting.name.clone(), content.clone());
            move |this, _, window, cx| {
                this.edit(
                    Editing::Waiting(id.clone()),
                    name.clone(),
                    content.clone(),
                    window,
                    cx,
                );
            }
        }));
        let mut actions = Vec::new();
        if on_other_pc.is_none() {
            if is_new {
                let kept = without_lines(&content.steps, &risky);
                if !risky.is_empty() && !kept.is_empty() {
                    let label = match risky.as_slice() {
                        [line] => format!("Save without step {}", line + 1),
                        _ => "Save without these steps".into(),
                    };
                    let without = Content {
                        steps: kept,
                        ..content.clone()
                    };
                    actions.push(self.accept_button(
                        "save-part",
                        label,
                        true,
                        waiting,
                        without,
                        cx,
                    ));
                }
                let label = if risky.is_empty() {
                    "Save"
                } else {
                    "Save all of it"
                };
                actions.push(self.accept_button(
                    "save-all",
                    label,
                    risky.is_empty(),
                    waiting,
                    content.clone(),
                    cx,
                ));
            } else {
                actions.push(self.accept_button(
                    "accept",
                    "Accept",
                    true,
                    waiting,
                    content.clone(),
                    cx,
                ));
            }
            actions.push(edit_first);
        }
        actions.push(if is_new {
            refuse("throw-away", "Throw away").color(Color::Error)
        } else {
            refuse("keep-mine", "Keep it as it is")
        });
        let (title, icon) = match (is_from_others, is_new) {
            (true, _) => ("Read this skill before agents use it", IconName::Warning),
            (false, true) => ("Zed wants to save this skill", IconName::Sparkle),
            (false, false) => ("Zed wants to change this skill", IconName::Sparkle),
        };
        let mut explanation = match waiting.reason {
            WaitingReason::TextFromOthers => format!(
                "The chat \"{}\" read text from others, such as a web page. That text could make \
                 agents do things you do not want.",
                waiting.chat.title
            ),
            WaitingReason::ChangeToOwnSkill => format!(
                "{} Your text stays as it is until you accept.",
                waiting.explanation
            ),
            WaitingReason::AskFirst if is_new => "Agents use it after you save it.".into(),
            WaitingReason::AskFirst => waiting.explanation.clone(),
        };
        if let Some(pc) = on_other_pc {
            explanation.push_str(&format!(
                " The file is on your {}. Accept the change there.",
                pc.lowercase()
            ));
        }
        let warning = match risky.as_slice() {
            [] => None,
            [line] => Some(format!(
                "Look well at step {}. It gets or sends something, or uses something private.",
                line + 1
            )),
            lines => {
                let lines: Vec<String> = lines.iter().map(|line| (line + 1).to_string()).collect();
                Some(format!(
                    "Look well at steps {}. They get or send something, or use something private.",
                    lines.join(", ")
                ))
            }
        };
        v_flex()
            .gap_6()
            .child(self.back(cx))
            .child(heading(waiting.name.clone(), subtitle))
            .child(
                card(cx)
                    .child(title_row(icon, Color::Warning, title))
                    .child(Label::new(explanation))
                    .when(!content.summary().is_empty(), |this| {
                        this.child(part(
                            "When agents use it",
                            Label::new(content.summary()).into_any_element(),
                        ))
                    })
                    .child(lines(&shown, cx))
                    .children(warning.map(|warning| Label::new(warning).color(Color::Warning)))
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
                            skills.change_settings(|settings| set(settings, permission), cx);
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

    fn model_menu(
        &self,
        settings: &SkillSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let local = models::local_model(cx);
        let local_label = local
            .as_ref()
            .map_or_else(|| "Local model".into(), |model| model.label(cx));
        let current = settings.model.as_ref().map(|(id, _)| id.clone());
        let label = match &settings.model {
            Some((_, name)) => name.clone(),
            None => local_label.clone(),
        };
        let mut choices = vec![(local_label, None)];
        choices.extend(
            models::other_model(cx).map(|model| (model.label(cx), Some((model.id, model.name)))),
        );
        if let Some((id, name)) = &settings.model
            && !choices
                .iter()
                .any(|(_, choice)| choice.as_ref().is_some_and(|(other, _)| other == id))
        {
            choices.push((name.clone(), settings.model.clone()));
        }
        let skills = self.skills.clone();
        let menu = ContextMenu::build(window, cx, move |mut menu, _, _| {
            for (label, choice) in choices {
                let skills = skills.clone();
                let is_current = choice.as_ref().map(|(id, _)| id) == current.as_ref();
                menu = menu.toggleable_entry(
                    label,
                    is_current,
                    IconPosition::End,
                    None,
                    move |_, cx| {
                        let choice = choice.clone();
                        skills.update(cx, |skills, cx| {
                            skills.change_settings(|settings| settings.model = choice, cx);
                        });
                    },
                );
            }
            menu
        });
        DropdownMenu::new("skill-model", label, menu)
            .style(DropdownStyle::Outlined)
            .into_any_element()
    }

    fn render_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let settings = self.skills.read(cx).store().settings.clone();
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
        let model = self.model_menu(&settings, window, cx);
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
                    skills.change_settings(|settings| settings.share_with_agents = is_on, cx);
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
        let skills = self.skills.read(cx);
        let content = match self.view.clone() {
            _ if let Some((_, form, _)) = &self.form => form.clone().into_any_element(),
            View::Settings => self.render_settings(window, cx),
            View::Skill(id) => match skills.store().skills.get(&id) {
                Some(skill) if !skill.is_deleted => self.render_skill(skill, cx),
                _ => self.render_all(cx),
            },
            View::Own(path) => match skills.own_skills().iter().find(|skill| skill.path == path) {
                Some(skill) => self.render_own(skill, cx),
                None => self.render_all(cx),
            },
            View::Waiting(id) => match skills.store().waiting.get(&id) {
                Some(waiting) if !waiting.is_done => self.render_waiting(waiting, cx),
                _ => self.render_all(cx),
            },
            View::All => self.render_all(cx),
        };
        let problem = self
            .problem
            .clone()
            .or_else(|| self.skills.read(cx).problem.clone());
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
                    .gap_4()
                    .children(problem.map(|problem| Label::new(problem).color(Color::Error)))
                    .child(content),
            )
    }
}
