use gpui::{Context, prelude::*};
use second_brain::{AgentChange, AgentWrite, AgentWriteStatus};
use ui::{Chip, Switch, SwitchLabelPosition, TintColor, prelude::*};

use crate::{notes_tab::relative_time, second_brain_page::SecondBrainPage};

impl SecondBrainPage {
    pub(crate) fn render_agent_writes(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let (waiting, finished): (Vec<_>, Vec<_>) = self
            .data
            .agent_writes
            .iter()
            .partition(|write| write.status == AgentWriteStatus::Waiting);
        let ask_first = self.store.read(cx).ask_first();
        let is_empty = waiting.is_empty() && finished.is_empty();
        let mut cards = |title: &'static str, writes: Vec<&AgentWrite>| {
            (!writes.is_empty()).then(|| {
                let cards = writes
                    .into_iter()
                    .map(|write| self.render_agent_write(write, cx).into_any_element())
                    .collect::<Vec<_>>();
                v_flex()
                    .gap_2()
                    .child(Label::new(title).size(LabelSize::Small).color(Color::Muted))
                    .children(cards)
            })
        };
        let waiting = cards("Waiting for you", waiting);
        let finished = cards("Earlier", finished);

        div()
            .id("second-brain-agent-writes")
            .size_full()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(46.))
                    .mx_auto()
                    .px_6()
                    .py_6()
                    .gap_5()
                    .child(
                        v_flex()
                            .gap_2()
                            .child(Label::new(
                                "Agents add short facts by themselves. To change or remove \
                                 existing text, they always ask you first.",
                            ))
                            .child(
                                Switch::new("ask-first", ask_first.into())
                                    .label("Also ask me before adding something")
                                    .label_position(SwitchLabelPosition::End)
                                    .on_click(cx.listener(|this, state: &ToggleState, _, cx| {
                                        let ask_first = *state == ToggleState::Selected;
                                        this.store.update(cx, |store, cx| {
                                            store.set_ask_first(ask_first, cx);
                                        });
                                        cx.notify();
                                    })),
                            ),
                    )
                    .children(waiting)
                    .children(finished)
                    .when(is_empty, |this| {
                        this.child(
                            Label::new("Agents have not added anything yet.").color(Color::Muted),
                        )
                    }),
            )
    }

    fn render_agent_write(
        &self,
        write: &AgentWrite,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        let project = self.project_name(write.project.as_deref());
        let note = write.path.rsplit('/').next().unwrap_or(&write.path);
        let mut details = format!("{} · {project} · {note}", write.agent);
        if let Some(time) = relative_time(&write.time) {
            details.push_str(&format!(" · {time}"));
        }
        let status = match write.status {
            AgentWriteStatus::Waiting | AgentWriteStatus::Saved => None,
            AgentWriteStatus::Undone => Some("Undone"),
            AgentWriteStatus::Declined => Some("Declined"),
        };
        let labeled = |label: &'static str, text: &str| {
            v_flex()
                .child(
                    Label::new(label)
                        .size(LabelSize::XSmall)
                        .color(Color::Muted),
                )
                .child(Label::new(text.to_string()))
        };
        let change = match &write.change {
            AgentChange::Add { text } => Label::new(text.clone()).into_any_element(),
            AgentChange::Replace { old_text, new_text } => v_flex()
                .gap_2()
                .child(labeled("Now", old_text))
                .child(if new_text.trim().is_empty() {
                    labeled("Becomes", "(removed)")
                } else {
                    labeled("Becomes", new_text)
                })
                .into_any_element(),
        };

        v_flex()
            .p_3()
            .gap_2()
            .rounded_md()
            .border_1()
            .border_color(colors.border_variant)
            .bg(colors.elevated_surface_background)
            .child(change)
            .child(
                Label::new(format!("Why: {}", write.reason))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Label::new(details)
                                .size(LabelSize::Small)
                                .color(Color::Muted)
                                .truncate(),
                        ),
                    )
                    .children(status.map(Chip::new))
                    .children(self.render_agent_write_buttons(write, cx)),
            )
    }

    fn render_agent_write_buttons(
        &self,
        write: &AgentWrite,
        cx: &mut Context<Self>,
    ) -> Vec<Button> {
        type Change = fn(
            &mut crate::SecondBrainStore,
            String,
            &mut Context<crate::SecondBrainStore>,
        ) -> gpui::Task<anyhow::Result<()>>;
        let change_button = |label: &'static str, change: Change, cx: &mut Context<Self>| {
            let id = write.id.clone();
            Button::new(format!("{label}-{id}"), label).on_click(cx.listener(
                move |this, _, _, cx| {
                    let change = this
                        .store
                        .update(cx, |store, cx| change(store, id.clone(), cx));
                    this.run_change(change, cx);
                },
            ))
        };
        let path = write.path.clone();
        let open_note = Button::new(format!("open-{}", write.id), "Open note").on_click(
            cx.listener(move |this, _, _, cx| {
                this.filter = Some(crate::second_brain_page::Filter::All);
                this.select_note(path.clone(), cx);
            }),
        );
        match write.status {
            AgentWriteStatus::Waiting => vec![
                change_button("Decline", crate::SecondBrainStore::decline, cx),
                change_button("Approve", crate::SecondBrainStore::approve, cx)
                    .style(ButtonStyle::Tinted(TintColor::Accent)),
            ],
            AgentWriteStatus::Saved => vec![
                open_note,
                change_button("Undo", crate::SecondBrainStore::undo, cx)
                    .style(ButtonStyle::Outlined),
            ],
            AgentWriteStatus::Undone => {
                vec![change_button(
                    "Put back",
                    crate::SecondBrainStore::approve,
                    cx,
                )]
            }
            AgentWriteStatus::Declined => {
                vec![change_button(
                    "Add anyway",
                    crate::SecondBrainStore::approve,
                    cx,
                )]
            }
        }
    }
}
