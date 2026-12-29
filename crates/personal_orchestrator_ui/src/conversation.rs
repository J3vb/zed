use gpui::{AnyElement, Focusable, FontWeight, PromptLevel, Window, prelude::*};
use personal_network::coordinator::{
    ChatLine, Choice, MessageType, Operation, Prompt, PromptKind, Section, TaskKind,
};
use personal_orchestrator_host::{Host, available_models};
use ui::{TintColor, prelude::*};
use util::ResultExt as _;

use crate::{ProjectChat, caption, connection, dropdown, heading, open_settings};

pub(crate) const KINDS: [(TaskKind, &str); 5] = [
    (TaskKind::Research, "Research"),
    (TaskKind::Code, "Write code"),
    (TaskKind::Test, "Tests"),
    (TaskKind::Review, "Code review"),
    (TaskKind::HeavyWork, "Heavy work"),
];

impl ProjectChat {
    pub(crate) fn conversation(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let task = self
            .board
            .tasks
            .iter()
            .find(|row| Some(row.id) == self.selected);
        let back = self.selected.is_some() || self.creating.is_some();
        let name = self.entry.name.clone();
        let title = if self.creating.is_some() {
            "New task".to_string()
        } else if self.selected.is_some() {
            task.map(|row| row.title.clone())
                .unwrap_or_else(|| "Task".to_string())
        } else {
            name.clone()
        };
        let header = h_flex()
            .flex_none()
            .h_12()
            .px_4()
            .gap_2()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(
                h_flex()
                    .min_w_0()
                    .flex_1()
                    .gap_2()
                    .overflow_hidden()
                    .when(back, |row| {
                        row.child(
                            Button::new("back-to-project", name)
                                .start_icon(Icon::new(IconName::ChevronLeft))
                                .on_click(cx.listener(|page, _, window, cx| {
                                    page.select(None, None, window, cx)
                                })),
                        )
                    })
                    .child(heading(title)),
            )
            .child(connection(cx));
        let mut center = v_flex().size_full().child(header);
        if let Some(task) = task {
            center = center.child(self.details(task, window, cx));
        }
        let mut messages = v_flex()
            .id("coordinator-messages")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .px_5()
            .py_4()
            .gap_4();
        if self.creating.is_none() {
            if self.board.older
                && let Some(sequence) = self.board.lines.first().map(|line| line.sequence)
            {
                messages = messages.child(Button::new("earlier", "Earlier messages").on_click(
                    cx.listener(move |page, _, _, cx| {
                        page.history.push(sequence);
                        page.reload(cx);
                    }),
                ));
            }
            if self.board.lines.is_empty()
                && self.selected.is_none()
                && self.connection_error.is_none()
            {
                messages = messages.child(v_flex().gap_1().pt_4()
                    .child(heading("What would you like to do?"))
                    .child(caption("The coordinator will split your request into tasks and bring questions back here.")));
            }
            for line in &self.board.lines {
                if line.kind == MessageType::Question
                    && self
                        .board
                        .prompts
                        .iter()
                        .any(|prompt| prompt.task == line.task && prompt.text == line.text)
                {
                    continue;
                }
                messages = messages.child(self.line(line, cx));
            }
            if !self.history.is_empty() {
                messages = messages.child(Button::new("newer", "Newer messages").on_click(
                    cx.listener(|page, _, _, cx| {
                        page.history.pop();
                        page.reload(cx);
                    }),
                ));
            } else {
                for prompt in &self.board.prompts {
                    messages = messages.child(self.prompt(prompt, cx));
                }
            }
            if let Some(task) = task
                && task.section == Section::ReadyForReview
                && (!self.entry.remote || task.local_only)
            {
                let id = task.id;
                messages = messages.child(
                    Button::new("mark-reviewed", "Mark as reviewed")
                        .style(ButtonStyle::Outlined)
                        .disabled(self.sending)
                        .on_click(cx.listener(move |page, _, window, cx| {
                            page.submit(Operation::Reviewed { task: id }, false, window, cx)
                        })),
                );
            }
        } else {
            messages = messages.child(caption(
                "Describe a single task. Choose its type below to apply the model rule.",
            ));
        }
        center
            .child(messages)
            .when_some(
                self.connection_error.as_ref().or(self.error.as_ref()),
                |center, error| {
                    center.child(
                        h_flex()
                            .px_5()
                            .gap_2()
                            .child(Label::new(error.clone()).color(Color::Error))
                            .when(self.connection_error.is_some(), |row| {
                                row.child(
                                    Button::new("reload-project", "Retry")
                                        .on_click(cx.listener(|page, _, _, cx| page.connect(cx))),
                                )
                            }),
                    )
                },
            )
            .child(self.input(window, cx))
    }

    fn line(&self, line: &ChatLine, cx: &Context<Self>) -> AnyElement {
        let text = line.text.clone();
        if matches!(line.kind, MessageType::User | MessageType::Answer) {
            return h_flex()
                .flex_none()
                .justify_end()
                .child(
                    div()
                        .max_w(relative(0.9))
                        .px_3()
                        .py_2()
                        .rounded_lg()
                        .bg(cx.theme().colors().element_selected)
                        .child(text),
                )
                .into_any_element();
        }
        let name = if self.selected.is_some() {
            self.board
                .tasks
                .iter()
                .find(|row| Some(row.id) == self.selected)
                .map(|task| task.model.clone())
                .unwrap_or_else(|| line.title.clone())
        } else {
            line.title.clone()
        };
        let link =
            self.selected.is_none() && self.board.tasks.iter().any(|task| task.id == line.task);
        let id = line.task;
        v_flex()
            .flex_none()
            .gap_1()
            .items_start()
            .when(link, |message| {
                message.child(
                    Button::new(
                        SharedString::from(format!("line-{}", line.sequence)),
                        name.clone(),
                    )
                    .color(Color::Accent)
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.select(Some(id), None, window, cx)
                    })),
                )
            })
            .when(!link, |message| {
                message.child(Label::new(name).weight(FontWeight::SEMIBOLD))
            })
            .child(
                div()
                    .w_full()
                    .when(line.kind == MessageType::Error, |d| {
                        d.text_color(Color::Error.color(cx))
                    })
                    .when(line.kind == MessageType::Step, |d| {
                        d.text_color(Color::Muted.color(cx)).text_sm()
                    })
                    .child(text),
            )
            .when(
                line.kind == MessageType::Result && self.selected.is_none() && !self.entry.remote,
                |message| {
                    message.child(
                        Button::new(
                            SharedString::from(format!("decisions-{}", line.sequence)),
                            "View decisions in Second Brain",
                        )
                        .color(Color::Accent)
                        .start_icon(Icon::new(IconName::Book))
                        .on_click(|_, window, cx| {
                            window.dispatch_action(Box::new(second_brain_ui::OpenSecondBrain), cx)
                        }),
                    )
                },
            )
            .into_any_element()
    }

    fn prompt(&self, prompt: &Prompt, cx: &Context<Self>) -> AnyElement {
        let task = prompt.task;
        let question = prompt.id;
        let control = |title: &'static str, answer: Choice| {
            Button::new(SharedString::from(format!("{title}-{question}")), title)
                .style(ButtonStyle::Outlined)
                .disabled(self.sending)
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.submit(
                        Operation::Answer {
                            task,
                            question,
                            choice: answer.clone(),
                        },
                        false,
                        window,
                        cx,
                    )
                }))
        };
        let mut buttons = h_flex().flex_wrap().gap_2().justify_end();
        if prompt.kind == PromptKind::OnLaptop {
            buttons = buttons.child(caption("Answer this request on the laptop."));
        } else {
            buttons = buttons.child(control("Deny", Choice::Deny));
            if prompt.kind == PromptKind::Permission {
                if prompt.can_always_allow && !self.entry.remote {
                    let always = Button::new(
                        SharedString::from(format!("always-{question}")),
                        "Always allow",
                    )
                    .style(ButtonStyle::Outlined)
                    .disabled(self.sending)
                    .on_click(cx.listener(move |page, _, window, cx| {
                        let confirm = window.prompt(
                            PromptLevel::Warning,
                            "Allow this kind of action in all projects?",
                            Some("This changes the coordinator permission in Settings for future tasks."),
                            &["Cancel", "Always allow"],
                            cx,
                        );
                        let project = page.entry.id.clone();
                        cx.spawn_in(window, async move |page, cx| {
                            if confirm.await == Ok(1) {
                                page.update_in(cx, |page, window, cx| {
                                    let operation = Host::always(&project, task, question, cx);
                                    page.finish(operation, false, window, cx);
                                })
                                .log_err();
                            }
                        })
                        .detach();
                    }));
                    buttons = buttons.child(always);
                }
                buttons = buttons.child(
                    control("Allow once", Choice::AllowOnce)
                        .style(ButtonStyle::Tinted(TintColor::Accent)),
                );
            } else if prompt.kind == PromptKind::Unavailable {
                buttons = buttons.child(
                    control("Retry", Choice::Retry).style(ButtonStyle::Tinted(TintColor::Accent)),
                );
            } else {
                let label = if prompt.kind == PromptKind::Unknown {
                    buttons = buttons.child(control("Retry", Choice::Retry));
                    "Already done"
                } else {
                    "Answer"
                };
                let prompt = prompt.clone();
                buttons = buttons.child(
                    Button::new(SharedString::from(format!("reply-{question}")), label)
                        .style(ButtonStyle::Tinted(TintColor::Accent))
                        .disabled(self.sending)
                        .on_click(cx.listener(move |page, _, window, cx| {
                            page.answering = Some(prompt.clone());
                            window.focus(&page.composer.focus_handle(cx), cx);
                            cx.notify();
                        })),
                );
            }
        }
        v_flex()
            .flex_none()
            .gap_3()
            .p_3()
            .rounded_lg()
            .border_1()
            .border_color(Color::Warning.color(cx).opacity(0.5))
            .bg(cx.theme().colors().panel_background)
            .child(
                h_flex()
                    .gap_2()
                    .child(Icon::new(IconName::CircleHelp).color(Color::Warning))
                    .child(Label::new("Needs your input").weight(FontWeight::SEMIBOLD)),
            )
            .child(
                div()
                    .w_full()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(cx.theme().colors().editor_background)
                    .child(prompt.text.clone()),
            )
            .child(buttons)
            .into_any_element()
    }

    fn input(&self, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let handle = cx.weak_entity();
        let selection = if let Some(kind) = self.creating {
            let name = KINDS
                .iter()
                .find(|(value, _)| *value == kind)
                .map(|(_, label)| *label)
                .unwrap_or("Task type");
            dropdown(
                "new-task-kind",
                name,
                KINDS
                    .iter()
                    .map(|(kind, label)| (label.to_string(), *kind))
                    .collect(),
                window,
                cx,
                move |kind, _, cx| {
                    handle
                        .update(cx, |page, cx| {
                            page.creating = Some(kind);
                            cx.notify();
                        })
                        .log_err();
                },
            )
            .into_any_element()
        } else if self.selected.is_some() {
            caption("Task chat").into_any_element()
        } else if self.entry.remote {
            caption(format!("Coordinator · {}", self.board.coordinator)).into_any_element()
        } else {
            let mut options = vec![("Managed local model".to_owned(), None)];
            options.extend(
                available_models(cx)
                    .into_iter()
                    .map(|model| (model.label(), Some(model))),
            );
            dropdown(
                "coordinator-model",
                format!("Coordinator · {}", self.board.coordinator),
                options,
                window,
                cx,
                move |model, window, cx| {
                    let change = Host::coordinator_model(model, cx);
                    handle
                        .update(cx, |page, cx| page.finish(change, false, window, cx))
                        .log_err();
                },
            )
            .into_any_element()
        };
        v_flex()
            .flex_none()
            .mx_5()
            .my_4()
            .p_3()
            .gap_2()
            .rounded_lg()
            .border_1()
            .border_color(cx.theme().colors().border)
            .bg(cx.theme().colors().panel_background)
            .when_some(self.answering.as_ref(), |field, prompt| {
                field.child(
                    h_flex()
                        .justify_between()
                        .child(caption(if prompt.kind == PromptKind::Unknown {
                            "Describe the result you verified on the laptop"
                        } else {
                            "Your answer to the selected question"
                        }))
                        .child(Button::new("cancel-answer", "Cancel").on_click(cx.listener(
                            |page, _, _, cx| {
                                page.answering = None;
                                cx.notify();
                            },
                        ))),
                )
            })
            .key_context("menu")
            .on_action(cx.listener(|page, _: &menu::Confirm, window, cx| page.send(window, cx)))
            .child(self.composer.clone())
            .child(
                h_flex()
                    .justify_between()
                    .gap_2()
                    .child(div().min_w_0().flex_1().overflow_hidden().child(selection))
                    .when(!self.entry.remote, |row| {
                        row.child(
                            IconButton::new("coordinator-settings", IconName::Settings)
                                .on_click(|_, window, cx| open_settings(window, cx)),
                        )
                    })
                    .child(
                        IconButton::new("send-to-coordinator", IconName::ArrowUp)
                            .style(ButtonStyle::Tinted(TintColor::Accent))
                            .disabled(
                                self.sending
                                    || self.composer.read(cx).is_empty(cx)
                                    || self.connection_error.is_some(),
                            )
                            .on_click(cx.listener(|page, _, window, cx| page.send(window, cx))),
                    ),
            )
    }
}
