//! The two voice buttons and the strip above the message box.

use std::sync::atomic::Ordering::Relaxed;

use ui::ProgressBar;
use voice_chat::{VoiceStatus, VoiceStatus::*};

use super::*;

pub(super) type Listener = Box<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

pub(super) fn main_button(id: &'static str, label: &'static str, on_click: Listener) -> Button {
    side_button(id, label, on_click).style(ButtonStyle::Tinted(TintColor::Accent))
}

pub(super) fn side_button(id: &'static str, label: &'static str, on_click: Listener) -> Button {
    Button::new(id, label)
        .size(ButtonSize::Medium)
        .style(ButtonStyle::Outlined)
        .on_click(on_click)
}

pub(super) fn note(text: impl Into<SharedString>) -> Label {
    Label::new(text)
        .size(LabelSize::Small)
        .color(Color::Muted)
        .truncate()
}

pub(super) fn message(
    title: impl Into<SharedString>,
    color: Color,
    text: impl Into<SharedString>,
) -> Div {
    v_flex()
        .child(Label::new(title).color(color))
        .child(Label::new(text).size(LabelSize::Small).color(Color::Muted))
}

pub(super) fn row(
    content: impl IntoElement,
    actions: impl IntoIterator<Item = Button>,
) -> AnyElement {
    h_flex()
        .w_full()
        .min_h_8()
        .gap_3()
        .justify_between()
        .child(div().flex_1().min_w_0().child(content))
        .child(h_flex().flex_none().gap_2().children(actions))
        .into_any_element()
}

fn sound(session: &VoiceSession, color: Color, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h_5()
        .gap_1()
        .children(session.bars().map(|height| {
            div()
                .w(px(3.))
                .h(px(f32::from(height)))
                .rounded_full()
                .bg(color.color(cx))
        }))
}

fn state(
    label: &'static str,
    color: Color,
    sound: Option<Div>,
    text: impl Into<SharedString>,
) -> Div {
    let text = text.into();
    h_flex()
        .min_w_0()
        .gap_3()
        .child(
            h_flex()
                .flex_none()
                .gap_2()
                .child(Indicator::dot().color(color))
                .child(Label::new(label).color(color)),
        )
        .children(sound)
        .when(!text.is_empty(), |this| {
            this.child(div().min_w_0().child(note(text)))
        })
}

impl ThreadView {
    /// Dictate and voice chat, next to Send.
    pub(in super::super) fn render_voice_buttons(&self, cx: &mut Context<Self>) -> AnyElement {
        let mode = self.voice_mode(cx);
        let button = |id, icon, start: &'static str, stop: &'static str, button_mode| {
            let is_active = mode == Some(button_mode);
            IconButton::new(id, icon)
                .icon_size(IconSize::Small)
                .icon_color(if is_active {
                    Color::Accent
                } else {
                    Color::Muted
                })
                .when(is_active, |this| {
                    this.style(ButtonStyle::Tinted(TintColor::Accent))
                })
                .tooltip(Tooltip::text(if is_active { stop } else { start }))
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_voice(button_mode, window, cx)
                }))
        };
        h_flex()
            .gap_1()
            .child(button(
                "dictate",
                IconName::Mic,
                "Dictate",
                "Stop Dictating",
                VoiceMode::Dictation,
            ))
            .child(button(
                "voice-chat",
                IconName::VoiceChat,
                "Voice Chat",
                "End Voice Chat",
                VoiceMode::Conversation,
            ))
            .into_any_element()
    }

    /// Everything about talking, on top of the message box.
    pub(in super::super) fn render_voice_strip(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let content = self
            .render_voice_download(cx)
            .or_else(|| self.render_voice_notice(cx))
            .or_else(|| self.render_task_question(cx))
            .or_else(|| self.render_task_notice(cx))
            .or_else(|| self.render_voice_session(cx))?;
        Some(
            div()
                .w_full()
                .flex_none()
                .px_8()
                .py_2()
                .border_t_1()
                .border_color(cx.theme().colors().border)
                .bg(cx.theme().colors().panel_background)
                .child(content)
                .into_any_element(),
        )
    }

    pub(super) fn voice_listener(
        cx: &mut Context<Self>,
        run: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
    ) -> Listener {
        Box::new(cx.listener(move |this, _, window, cx| run(this, window, cx)))
    }

    fn render_voice_download(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let (progress, _) = self.voice_chat.download.as_ref()?;
        let megabytes = |bytes: u64| bytes / 1_000_000;
        // The progress is about one of the files at a time.
        let total = voice_chat::DOWNLOAD_BYTES;
        let file_received = progress.received.load(Relaxed);
        let file_total = progress.total.load(Relaxed);
        let received = (VoiceModels::in_data_dir().installed_bytes() + file_received).min(total);
        let label = if file_total > 0 && file_received >= file_total {
            "Unpacking voice".to_string()
        } else {
            format!(
                "Downloading voice, {} of {} MB",
                megabytes(received),
                megabytes(total)
            )
        };
        Some(row(
            v_flex()
                .gap_1p5()
                .child(Label::new(label))
                .child(ProgressBar::new(
                    "voice-progress",
                    received as f32,
                    total as f32,
                    cx,
                )),
            [side_button(
                "voice-cancel",
                "Cancel",
                Self::voice_listener(cx, |this, _, cx| {
                    this.voice_chat.download = None;
                    this.stop_voice(cx);
                }),
            )],
        ))
    }

    fn render_voice_notice(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let close = |label, cx: &mut Context<Self>| {
            side_button(
                "voice-close",
                label,
                Self::voice_listener(cx, |this, _, cx| this.stop_voice(cx)),
            )
        };
        let retry = |cx: &mut Context<Self>| {
            main_button(
                "voice-retry",
                "Try again",
                Self::voice_listener(cx, Self::start_wanted_voice),
            )
        };
        Some(match self.voice_chat.notice.as_ref()? {
            VoiceNotice::Setup => row(
                message(
                    "Set up voice",
                    Color::Default,
                    format!(
                        "One download of {} MB. Your voice then becomes text on this PC.",
                        voice_chat::DOWNLOAD_BYTES / 1_000_000
                    ),
                ),
                [
                    main_button(
                        "voice-download",
                        "Download",
                        Self::voice_listener(cx, Self::download_voice_models),
                    ),
                    close("Not now", cx),
                ],
            ),
            VoiceNotice::DownloadStopped => row(
                message(
                    "Download stopped",
                    Color::Error,
                    "Check your internet connection and try again.",
                ),
                [
                    close("Not now", cx),
                    main_button(
                        "voice-retry",
                        "Try again",
                        Self::voice_listener(cx, Self::download_voice_models),
                    ),
                ],
            ),
            VoiceNotice::NoMicrophone => row(
                message(
                    "No microphone found",
                    Color::Error,
                    "Connect a microphone, or choose another one.",
                ),
                [
                    side_button(
                        "voice-settings",
                        "Settings",
                        Self::voice_listener(cx, |_, window, cx| {
                            window.dispatch_action(
                                Box::new(zed_actions::OpenSettingsAt {
                                    path: voice_chat::SETTINGS_PATH.to_string(),
                                    target: None,
                                }),
                                cx,
                            )
                        }),
                    ),
                    retry(cx),
                ],
            ),
            VoiceNotice::MicrophoneBlocked if cfg!(target_os = "windows") => row(
                message(
                    "Windows blocks the microphone",
                    Color::Error,
                    "Allow desktop apps to use it in Windows settings.",
                ),
                [
                    close("Close", cx),
                    main_button(
                        "voice-windows",
                        "Open Windows settings",
                        Self::voice_listener(cx, |_, _, cx| {
                            cx.open_url("ms-settings:privacy-microphone")
                        }),
                    ),
                ],
            ),
            VoiceNotice::MicrophoneBlocked => row(
                message(
                    "The microphone is blocked",
                    Color::Error,
                    "Allow Zed to use it in the system settings.",
                ),
                [close("Close", cx), retry(cx)],
            ),
            VoiceNotice::NoModel => {
                if !self.has_no_model(cx) {
                    return None;
                }
                row(
                    message(
                        "No model selected",
                        Color::Warning,
                        "Your words stay in the message box.",
                    ),
                    [
                        main_button(
                            "voice-model",
                            "Select model",
                            Self::voice_listener(cx, |_, window, cx| {
                                window.dispatch_action(ToggleModelSelector.boxed_clone(), cx)
                            }),
                        ),
                        close("Close", cx),
                    ],
                )
            }
            VoiceNotice::Failed(error) => row(
                message("Voice stopped", Color::Error, error.clone()),
                [close("Close", cx), retry(cx)],
            ),
        })
    }

    fn render_voice_session(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let session = self.voice_chat.session.clone()?;
        let session = session.read(cx);
        let (status, mode, is_muted) = (session.status(), session.mode(), session.is_muted());
        let bars = |color| Some(sound(session, color, cx));
        let is_busy = self.is_busy(cx);
        let work = is_busy.then(|| self.current_work(cx)).flatten();
        let needs_input = is_busy && self.thread.read(cx).is_waiting_for_confirmation();

        let (content, stop_work, skip) = if mode == VoiceMode::Dictation {
            let content = match status {
                Starting => state("Getting ready", Color::Muted, None, ""),
                _ if self.voice_chat.unclear.is_some() => unclear(),
                _ => state(
                    "Dictating",
                    Color::Accent,
                    bars(Color::Accent),
                    "Nothing is sent until you press Send",
                ),
            };
            (content, false, false)
        } else if is_muted {
            let content = state(
                "Microphone muted",
                Color::Warning,
                None,
                "Answers are still read aloud",
            );
            (content, false, false)
        } else if status == Hearing {
            let content = state("Hearing you", Color::Accent, bars(Color::Accent), "");
            (content, false, false)
        } else if status == Speaking {
            let content = state(
                "Speaking",
                Color::Success,
                bars(Color::Success),
                "Talk to interrupt",
            );
            (content, false, true)
        } else if let Some(model) = self.unreachable_voice_model(cx) {
            return Some(self.render_unreachable_model(model, cx));
        } else if needs_input {
            let content = state(
                "Needs your input",
                Color::Warning,
                None,
                work.unwrap_or_default(),
            );
            (content, true, false)
        } else if let Some(work) = work {
            (state("Working", Color::Accent, None, work), true, false)
        } else if is_busy {
            (state("Thinking", Color::Muted, None, ""), false, false)
        } else if self.voice_chat.unclear.is_some() {
            return Some(row(unclear(), [self.end_voice_button("End", cx)]));
        } else if status == VoiceStatus::Starting {
            (state("Getting ready", Color::Muted, None, ""), false, false)
        } else {
            let content = state("Listening", Color::Accent, bars(Color::Accent), "");
            (content, false, false)
        };

        let mut actions = Vec::new();
        if stop_work {
            actions.push(side_button(
                "voice-stop-work",
                "Stop work",
                Self::voice_listener(cx, |this, _, cx| this.cancel_generation(cx)),
            ));
        }
        if skip {
            actions.push(side_button(
                "voice-skip",
                "Skip",
                Self::voice_listener(cx, |this, _, cx| this.stop_reading_aloud(cx)),
            ));
        }
        if mode == VoiceMode::Dictation {
            actions.push(self.end_voice_button("Done", cx));
        } else {
            actions.push(self.mute_button(is_muted, cx));
            actions.push(self.end_voice_button("End", cx));
        }
        Some(row(content, actions))
    }

    pub(super) fn mute_button(&self, is_muted: bool, cx: &mut Context<Self>) -> Button {
        let mute = Self::voice_listener(cx, move |this, _, cx| {
            if let Some(session) = &this.voice_chat.session {
                session.update(cx, |session, cx| session.set_muted(!is_muted, cx));
            }
        });
        if is_muted {
            main_button("voice-unmute", "Unmute", mute)
        } else {
            side_button("voice-mute", "Mute", mute)
        }
    }

    pub(super) fn end_voice_button(&self, label: &'static str, cx: &mut Context<Self>) -> Button {
        side_button(
            "voice-end",
            label,
            Self::voice_listener(cx, |this, _, cx| this.stop_voice(cx)),
        )
    }

    fn render_unreachable_model(&self, model: SharedString, cx: &mut Context<Self>) -> AnyElement {
        row(
            message(
                format!("{model} is not reachable"),
                Color::Warning,
                "Start it, or choose another model.",
            ),
            [
                side_button(
                    "voice-retry",
                    "Try again",
                    Self::voice_listener(cx, |this, _, cx| this.retry_generation(cx)),
                ),
                main_button(
                    "voice-model",
                    "Select model",
                    Self::voice_listener(cx, |_, window, cx| {
                        window.dispatch_action(ToggleModelSelector.boxed_clone(), cx)
                    }),
                ),
            ],
        )
    }
}

fn unclear() -> Div {
    message(
        "Didn't catch that",
        Color::Warning,
        "Say it again. Nothing was sent.",
    )
}
