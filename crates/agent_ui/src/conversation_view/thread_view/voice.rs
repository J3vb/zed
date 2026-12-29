//! The microphone button in the message box: talk to the agent, hear it answer.

use std::sync::atomic::Ordering::Relaxed;

use gpui::Global;
use voice_chat::{VoiceChatSettings, VoiceModels, VoiceSession, VoiceSessionEvent, VoiceStatus};

use super::*;
use crate::local_engine_install::{CountingClient, InstallProgress};

const VISIBILITY_CHECK_INTERVAL: Duration = Duration::from_secs(1);

/// The only chat that uses the microphone at the moment.
struct ActiveVoiceChat(WeakEntity<ThreadView>);

impl Global for ActiveVoiceChat {}

#[derive(Default)]
pub(super) struct VoiceChat {
    session: Option<Entity<VoiceSession>>,
    subscriptions: Vec<Subscription>,
    stop_when_hidden: Option<Task<()>>,
    offers_download: bool,
    download: Option<(Arc<InstallProgress>, Task<()>)>,
    error: Option<SharedString>,
    read_aloud: ReadPosition,
}

/// How far the answers in the thread have been handed to the voice.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ReadPosition {
    entry: usize,
    bytes: usize,
}

#[derive(Debug, PartialEq, Eq)]
enum Unread {
    Text(String),
    EndOfAnswer,
}

impl ReadPosition {
    /// Returns what was added since the last call. Only the last entry can
    /// still grow, unless the agent is finished.
    fn take_unread(
        &mut self,
        entry_count: usize,
        is_finished: bool,
        text: impl Fn(usize) -> String,
    ) -> Vec<Unread> {
        let mut unread = Vec::new();
        while self.entry < entry_count {
            let text = text(self.entry);
            if let Some(added) = text.get(self.bytes..)
                && !added.is_empty()
            {
                unread.push(Unread::Text(added.to_string()));
                self.bytes = text.len();
            }
            if self.entry + 1 == entry_count && !is_finished {
                break;
            }
            if self.bytes > 0 {
                unread.push(Unread::EndOfAnswer);
            }
            *self = Self {
                entry: self.entry + 1,
                bytes: 0,
            };
        }
        unread
    }
}

impl ThreadView {
    fn toggle_voice_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.voice_chat.session.is_some() {
            self.stop_voice_chat(cx);
            return;
        }
        if self.voice_chat.download.is_some() {
            return;
        }
        self.voice_chat.error = None;
        if VoiceModels::in_data_dir().is_installed() {
            self.start_voice_chat(window, cx);
        } else {
            self.voice_chat.offers_download = !self.voice_chat.offers_download;
        }
        cx.notify();
    }

    fn start_voice_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        if let Some(active) = cx.try_global::<ActiveVoiceChat>()
            && active.0 != this
        {
            let previous = active.0.clone();
            if let Err(error) = previous.update(cx, |previous, cx| previous.stop_voice_chat(cx)) {
                log::debug!("the previous voice chat is gone: {error:#}");
            }
        }

        let session = cx.new(|cx| VoiceSession::new(VoiceModels::in_data_dir(), cx));
        if let Err(error) = session.update(cx, |session, cx| session.start(cx)) {
            self.voice_chat.error = Some(format!("{error:#}").into());
            cx.notify();
            return;
        }

        self.voice_chat.read_aloud = ReadPosition {
            entry: self.thread.read(cx).entries().len(),
            bytes: 0,
        };
        self.voice_chat.subscriptions = vec![
            cx.observe(&session, |_, _, cx| cx.notify()),
            cx.subscribe_in(&session, window, Self::handle_voice_event),
            cx.subscribe(&self.thread, |this, _, event, cx| match event {
                AcpThreadEvent::NewEntry | AcpThreadEvent::EntryUpdated(_) => {
                    this.read_answer_aloud(false, cx)
                }
                AcpThreadEvent::Stopped { .. } => this.read_answer_aloud(true, cx),
                _ => {}
            }),
        ];
        self.voice_chat.session = Some(session);
        self.voice_chat.stop_when_hidden = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(VISIBILITY_CHECK_INTERVAL)
                    .await;
                let is_running = this.update(cx, |this, cx| {
                    let is_shown = this.is_shown_in_agent_panel(cx);
                    if !is_shown {
                        this.stop_voice_chat(cx);
                    }
                    is_shown
                });
                if !is_running.unwrap_or(false) {
                    break;
                }
            }
        }));
        cx.set_global(ActiveVoiceChat(this));
        cx.notify();
    }

    fn stop_voice_chat(&mut self, cx: &mut Context<Self>) {
        self.voice_chat.session = None;
        self.voice_chat.subscriptions.clear();
        self.voice_chat.stop_when_hidden = None;
        cx.notify();
    }

    /// The microphone must not stay on for a chat nobody is looking at.
    fn is_shown_in_agent_panel(&self, cx: &Context<Self>) -> bool {
        let Some(workspace) = self.workspace.upgrade() else {
            return false;
        };
        // A page of the left menu covers the chat while its panel stays open.
        !workspace.read(cx).has_page()
            && crate::AgentPanel::is_visible(&workspace, cx)
            && workspace
                .read(cx)
                .panel::<crate::AgentPanel>(cx)
                .and_then(|panel| panel.read(cx).active_thread_view(cx))
                .is_some_and(|view| view.entity_id() == cx.entity_id())
    }

    fn handle_voice_event(
        &mut self,
        _: &Entity<VoiceSession>,
        event: &VoiceSessionEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            VoiceSessionEvent::Said { text, interrupted } => {
                self.receive_spoken_message(text, *interrupted, window, cx)
            }
            VoiceSessionEvent::Failed(error) => {
                self.voice_chat.error = Some(error.clone());
                self.stop_voice_chat(cx);
            }
        }
    }

    pub(in crate::conversation_view) fn receive_spoken_message(
        &mut self,
        text: &str,
        interrupted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let needs_space = {
            let typed = self.message_editor.read(cx).text(cx);
            !typed.is_empty() && !typed.ends_with(char::is_whitespace)
        };
        self.message_editor.update(cx, |editor, cx| {
            if needs_space {
                editor.insert_text(" ", window, cx);
            }
            editor.insert_text(text, window, cx);
        });
        if interrupted {
            // The rest of the answer that was talked through stays silent.
            self.voice_chat.read_aloud = ReadPosition {
                entry: self.thread.read(cx).entries().len(),
                bytes: 0,
            };
        }
        if !VoiceChatSettings::get_global(cx).send_after_pause {
            return;
        }
        let has_no_model = self
            .as_native_thread(cx)
            .is_some_and(|thread| thread.read(cx).model().is_none());
        if has_no_model {
            self.handle_thread_error(ThreadError::NoModelSelected, cx);
            return;
        }
        if interrupted {
            self.interrupt_and_send(window, cx);
        } else {
            self.send(window, cx);
        }
    }

    fn read_answer_aloud(&mut self, is_finished: bool, cx: &mut Context<Self>) {
        let Some(session) = self.voice_chat.session.clone() else {
            return;
        };
        let thread = self.thread.read(cx);
        let entries = thread.entries();
        let unread = self
            .voice_chat
            .read_aloud
            .take_unread(entries.len(), is_finished, |index| {
                entries
                    .get(index)
                    .map(|entry| spoken_text(entry, cx))
                    .unwrap_or_default()
            });
        session.update(cx, |session, cx| {
            for piece in unread {
                match piece {
                    Unread::Text(text) => session.answer(&text, cx),
                    Unread::EndOfAnswer => session.finish_answer(cx),
                }
            }
        });
    }

    fn download_voice_models(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let progress = Arc::new(InstallProgress::default());
        let http_client = Arc::new(CountingClient {
            http_client: cx.http_client(),
            progress: progress.clone(),
        });
        let executor = cx.background_executor().clone();
        let task = cx.spawn_in(window, async move |this, cx| {
            let install = VoiceModels::in_data_dir();
            let install = install.install(http_client, executor).fuse();
            futures::pin_mut!(install);
            let result = loop {
                let refresh = cx
                    .background_executor()
                    .timer(Duration::from_millis(250))
                    .fuse();
                futures::pin_mut!(refresh);
                futures::select_biased! {
                    result = install => break result,
                    _ = refresh => {
                        if this.update(cx, |_, cx| cx.notify()).is_err() {
                            return;
                        }
                    }
                }
            };
            this.update_in(cx, |this, window, cx| {
                this.voice_chat.download = None;
                match result {
                    Ok(()) => this.start_voice_chat(window, cx),
                    Err(error) => this.voice_chat.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
            .log_err();
        });
        self.voice_chat.offers_download = false;
        self.voice_chat.error = None;
        self.voice_chat.download = Some((progress, task));
        cx.notify();
    }

    pub(super) fn render_voice_button(&self, cx: &mut Context<Self>) -> IconButton {
        let is_active = self.voice_chat.session.is_some();
        IconButton::new("voice-chat", IconName::Mic)
            .icon_size(IconSize::Small)
            .icon_color(if is_active {
                Color::Accent
            } else {
                Color::Muted
            })
            .toggle_state(is_active)
            .tooltip(Tooltip::text(if is_active {
                "Stop Talking"
            } else {
                "Talk to the Agent"
            }))
            .on_click(cx.listener(|this, _, window, cx| this.toggle_voice_chat(window, cx)))
    }

    pub(super) fn render_voice_bar(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let bar = h_flex()
            .id("voice-bar")
            .w_full()
            .min_w_0()
            .flex_none()
            .gap_2()
            .items_start();

        if let Some(session) = &self.voice_chat.session {
            let session = session.read(cx);
            let status = session.status();
            let (label, color) = match status {
                VoiceStatus::Starting => ("Getting ready…", Color::Muted),
                VoiceStatus::Listening => ("Listening", Color::Accent),
                VoiceStatus::Hearing => ("Hearing you", Color::Accent),
                VoiceStatus::Speaking => ("Speaking", Color::Success),
            };
            let preview = session.preview().clone();
            return Some(
                bar.child(
                    h_flex()
                        .flex_none()
                        .gap_1p5()
                        .child(Indicator::dot().color(color))
                        .child(Label::new(label).size(LabelSize::Small).color(color)),
                )
                .child(div().flex_1().min_w_0().when(!preview.is_empty(), |this| {
                    this.child(Label::new(preview).color(Color::Muted))
                }))
                .when(status == VoiceStatus::Speaking, |this| {
                    this.child(
                        Button::new("stop-speaking", "Skip")
                            .label_size(LabelSize::Small)
                            .tooltip(Tooltip::text("Stop reading this answer aloud"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.voice_chat.read_aloud = ReadPosition {
                                    entry: this.thread.read(cx).entries().len(),
                                    bytes: 0,
                                };
                                if let Some(session) = &this.voice_chat.session {
                                    session.update(cx, |session, cx| session.stop_speaking(cx));
                                }
                            })),
                    )
                })
                .child(
                    Button::new("stop-voice-chat", "Stop")
                        .label_size(LabelSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| this.stop_voice_chat(cx))),
                )
                .into_any_element(),
            );
        }

        if let Some((progress, _)) = &self.voice_chat.download {
            let received = progress.received.load(Relaxed);
            let total = progress.total.load(Relaxed);
            let label = if total > 0 && received >= total {
                "Unpacking the speech models…".to_string()
            } else {
                format!(
                    "Downloading the speech models: {} of {} MB",
                    received / 1_000_000,
                    total / 1_000_000
                )
            };
            return Some(
                bar.child(
                    div()
                        .flex_1()
                        .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                )
                .child(
                    Button::new("cancel-voice-download", "Cancel")
                        .label_size(LabelSize::Small)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.voice_chat.download = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
        }

        if let Some(error) = &self.voice_chat.error {
            return Some(
                bar.child(
                    div().flex_1().min_w_0().child(
                        Label::new(error.clone())
                            .size(LabelSize::Small)
                            .color(Color::Error),
                    ),
                )
                .child(
                    IconButton::new("dismiss-voice-error", IconName::Close)
                        .icon_size(IconSize::Small)
                        .tooltip(Tooltip::text("Dismiss"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.voice_chat.error = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
            );
        }

        self.voice_chat.offers_download.then(|| {
            bar.child(
                div().flex_1().min_w_0().child(
                    Label::new(format!(
                        "Talking needs a one-time download of {} MB. After that your voice stays on this PC.",
                        voice_chat::DOWNLOAD_BYTES / 1_000_000
                    ))
                    .size(LabelSize::Small)
                    .color(Color::Muted),
                ),
            )
            .child(
                Button::new("download-voice-models", "Download")
                    .label_size(LabelSize::Small)
                    .style(ButtonStyle::Filled)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.download_voice_models(window, cx)
                    })),
            )
            .into_any_element()
        })
    }
}

/// The answer itself, without the agent's thoughts, tools or subagents.
fn spoken_text(entry: &AgentThreadEntry, cx: &App) -> String {
    let AgentThreadEntry::AssistantMessage(message) = entry else {
        return String::new();
    };
    if message.is_subagent_output {
        return String::new();
    }
    message
        .chunks
        .iter()
        .filter_map(|chunk| match chunk {
            AssistantMessageChunk::Message { block, .. } => Some(block),
            AssistantMessageChunk::Thought { .. } => None,
        })
        .flat_map(|block| block.markdowns())
        .map(|markdown| markdown.read(cx).source().to_string())
        .join("\n\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_every_part_of_an_answer_once() {
        let mut position = ReadPosition { entry: 1, bytes: 0 };
        let mut read = |entries: &[&str], is_finished| {
            position.take_unread(entries.len(), is_finished, |index| {
                entries[index].to_string()
            })
        };
        let text = |text: &str| Unread::Text(text.to_string());

        assert_eq!(read(&["Old answer"], false), []);
        assert_eq!(read(&["Old answer", "Ik kijk"], false), [text("Ik kijk")]);
        assert_eq!(read(&["Old answer", "Ik kijk"], false), []);
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar"], false),
            [text(" even."), Unread::EndOfAnswer, text("Klaar")]
        );
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar."], true),
            [text("."), Unread::EndOfAnswer]
        );
        assert_eq!(
            read(&["Old answer", "Ik kijk even.", "", "Klaar."], true),
            []
        );
    }
}
