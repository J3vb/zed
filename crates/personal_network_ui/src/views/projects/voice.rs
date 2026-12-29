//! Talking to an agent on the laptop from the desktop.

use gpui::{AppContext as _, Context, Entity, SharedString, Subscription};
use personal_network::{Action, Answer};
use settings::Settings as _;
use ui::{Indicator, prelude::*};
use voice_chat::{VoiceChatSettings, VoiceSession, VoiceSessionEvent, VoiceStatus};

use super::Projects;
use crate::{
    desktop::{Desktop, Selection, Tab},
    views::{button, caption},
};

#[derive(Default)]
pub(super) struct VoiceChat {
    active: Option<ActiveChat>,
    error: Option<SharedString>,
}

struct ActiveChat {
    session: Entity<VoiceSession>,
    selection: Selection,
    /// The laptop is making the thread for the first message.
    starts_thread: bool,
    /// Said while the agent was still busy.
    unsent: String,
    read_aloud: ReadPosition,
    _subscriptions: Vec<Subscription>,
}

/// How much of the agent's answers has been handed to the voice.
#[derive(Debug, Default, PartialEq, Eq)]
enum ReadPosition {
    /// Everything that is already there stays silent.
    #[default]
    SkipExisting,
    At {
        turn: usize,
        bytes: usize,
    },
}

#[derive(Debug, Default, PartialEq, Eq)]
struct Unread {
    text: String,
    is_end: bool,
}

impl ReadPosition {
    fn take_unread(&mut self, answer: &Answer, is_finished: bool) -> Unread {
        let read = match self {
            Self::At { turn, bytes } if *turn == answer.turn => *bytes,
            Self::At { .. } => 0,
            Self::SkipExisting => answer.text.len(),
        };
        let text = answer.text.get(read..).unwrap_or_default().to_string();
        *self = Self::At {
            turn: answer.turn,
            bytes: read.max(answer.text.len()),
        };
        Unread {
            is_end: is_finished,
            text,
        }
    }

    /// Leaves out the rest of the answer the agent is giving now.
    fn skip(&mut self, answer: &Answer) {
        *self = Self::At {
            turn: answer.turn,
            bytes: usize::MAX,
        };
    }
}

fn is_busy(desktop: &Desktop) -> bool {
    desktop.waiting()
        || desktop.executing_selection()
        || desktop
            .thread
            .as_ref()
            .is_some_and(|thread| thread.phase.active())
}

impl Projects {
    fn toggle_voice_chat(&mut self, cx: &mut Context<Self>) {
        if self.voice_chat.active.is_some() {
            self.stop_voice_chat(cx);
            return;
        }
        self.voice_chat.error = None;
        let session = cx.new(VoiceSession::new);
        if let Err(error) = session.update(cx, |session, cx| session.start(cx)) {
            self.voice_chat.error = Some(format!("{error:#}").into());
            cx.notify();
            return;
        }
        let desktop = &self.state.read(cx).desktop;
        self.voice_chat.active = Some(ActiveChat {
            selection: desktop.selection.clone(),
            starts_thread: false,
            unsent: String::new(),
            read_aloud: if desktop.selection.item.is_none() {
                ReadPosition::At { turn: 0, bytes: 0 }
            } else {
                ReadPosition::SkipExisting
            },
            _subscriptions: vec![
                cx.observe(&session, |_, _, cx| cx.notify()),
                cx.subscribe(&session, Self::handle_voice_event),
            ],
            session,
        });
        self.update_voice_chat(cx);
        cx.notify();
    }

    fn stop_voice_chat(&mut self, cx: &mut Context<Self>) {
        if let Some(chat) = self.voice_chat.active.take() {
            self.state.update(cx, |state, cx| {
                state.desktop.add_to_draft(&chat.selection, &chat.unsent);
                cx.notify();
            });
        }
        cx.notify();
    }

    fn handle_voice_event(
        &mut self,
        _: Entity<VoiceSession>,
        event: &VoiceSessionEvent,
        cx: &mut Context<Self>,
    ) {
        match event {
            VoiceSessionEvent::Said { text, interrupted } => {
                let state = self.state.clone();
                if let Some(chat) = &mut self.voice_chat.active {
                    if *interrupted {
                        chat.read_aloud.skip(&state.read(cx).desktop.answer);
                    }
                    if !chat.unsent.is_empty() {
                        chat.unsent.push(' ');
                    }
                    chat.unsent.push_str(text);
                }
                self.update_voice_chat(cx);
            }
            VoiceSessionEvent::Failed(error) => {
                self.voice_chat.error = Some(error.clone());
                self.stop_voice_chat(cx);
            }
        }
    }

    /// Follows the thread: sends what was said and reads the answer aloud.
    pub(super) fn update_voice_chat(&mut self, cx: &mut Context<Self>) {
        let state = self.state.clone();
        let Some(chat) = &mut self.voice_chat.active else {
            return;
        };
        let desktop = &state.read(cx).desktop;
        if desktop.selection != chat.selection {
            let is_new_thread = chat.starts_thread
                && desktop.selection.tab == Tab::Threads
                && desktop.selection.project == chat.selection.project
                && desktop.selection.item.is_some();
            if !is_new_thread {
                self.stop_voice_chat(cx);
                return;
            }
            chat.selection = desktop.selection.clone();
            chat.starts_thread = false;
        }
        if desktop.has_answer {
            let is_finished = !is_busy(desktop);
            let unread = chat.read_aloud.take_unread(&desktop.answer, is_finished);
            if !unread.text.is_empty() || unread.is_end {
                chat.session.update(cx, |session, cx| {
                    session.answer(&unread.text, cx);
                    if unread.is_end {
                        session.finish_answer(cx);
                    }
                });
            }
        }

        let desktop = &state.read(cx).desktop;
        if chat.unsent.is_empty() || desktop.waiting() || desktop.executing_selection() {
            return;
        }
        let send = VoiceChatSettings::get_global(cx).send_after_pause;
        if send && is_busy(desktop) {
            return;
        }
        let unsent = std::mem::take(&mut chat.unsent);
        let selection = chat.selection.clone();
        chat.starts_thread |= send && selection.item.is_none();
        state.update(cx, |state, cx| {
            let desktop = &mut state.desktop;
            desktop.add_to_draft(&selection, &unsent);
            if send {
                let draft = desktop.draft();
                let action = Action::Prompt {
                    thread: selection.item,
                    text: draft.text.clone(),
                };
                if let Err(error) = desktop.submit(action, draft) {
                    desktop.error = Some(error.to_string());
                }
            }
            cx.notify();
        });
    }

    /// Typed messages belong to the conversation too.
    pub(super) fn voice_chat_sends(&mut self) {
        if let Some(chat) = &mut self.voice_chat.active {
            chat.starts_thread |= chat.selection.item.is_none();
        }
    }

    pub(super) fn voice_button(&self, desktop: &Desktop, cx: &Context<Self>) -> AnyElement {
        let is_active = self.voice_chat.active.is_some();
        button(
            "remote-voice",
            if is_active { "Stop talking" } else { "Talk" },
        )
        .start_icon(Icon::new(IconName::Mic).size(IconSize::Small))
        .toggle_state(is_active)
        .disabled(!desktop.connected)
        .on_click(cx.listener(|view, _, _, cx| view.toggle_voice_chat(cx)))
        .into_any_element()
    }

    pub(super) fn voice_bar(&self, cx: &Context<Self>) -> Option<AnyElement> {
        let Some(chat) = &self.voice_chat.active else {
            let error = self.voice_chat.error.clone()?;
            return Some(Label::new(error).color(Color::Error).into_any_element());
        };
        let session = chat.session.read(cx);
        let status = session.status();
        let color = match status {
            VoiceStatus::Starting => Color::Muted,
            VoiceStatus::Listening | VoiceStatus::Hearing => Color::Accent,
            VoiceStatus::Speaking => Color::Success,
        };
        let preview = session.preview().clone();
        Some(
            v_flex()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Indicator::dot().color(color))
                        .child(Label::new(status.label()).color(color))
                        .when(!preview.is_empty(), |this| {
                            this.child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(Label::new(preview).color(Color::Muted)),
                            )
                        })
                        .when(status == VoiceStatus::Speaking, |this| {
                            this.child(button("remote-skip-answer", "Skip").on_click(cx.listener(
                                |view, _, _, cx| {
                                    let state = view.state.clone();
                                    if let Some(chat) = &mut view.voice_chat.active {
                                        chat.read_aloud.skip(&state.read(cx).desktop.answer);
                                        chat.session
                                            .update(cx, |session, cx| session.stop_speaking(cx));
                                    }
                                },
                            )))
                        }),
                )
                .when(!chat.unsent.is_empty(), |this| {
                    this.child(caption(format!(
                        "Sent when the agent is ready: {}",
                        chat.unsent
                    )))
                })
                .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_only_new_parts_of_the_answer() {
        let answer = |turn, text: &str| Answer {
            turn,
            text: text.into(),
        };
        let mut position = ReadPosition::SkipExisting;
        let mut read = |answer: &Answer| position.take_unread(answer, false).text;
        assert_eq!(read(&answer(1, "Old.")), "");
        assert_eq!(read(&answer(1, "Old. More")), " More");
        assert_eq!(read(&answer(2, "Next")), "Next");
        assert_eq!(read(&answer(2, "Next")), "");

        position.skip(&answer(2, "Next"));
        assert_eq!(position.take_unread(&answer(2, "Next one"), true).text, "");
        assert_eq!(
            position.take_unread(&answer(3, "Third"), true).text,
            "Third"
        );
    }
}
