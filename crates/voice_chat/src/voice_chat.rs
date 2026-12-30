//! Talking with an agent: speech becomes text for the message box, and the
//! answer is read aloud. All speech models run locally.

mod engine;
mod models;
mod speech_text;

use anyhow::Result;
use audio::{VOICE_INPUT_SAMPLE_RATE, VoiceDevices};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{Context, EventEmitter, SharedString, Task};
use settings::{RegisterSetting, Settings, SpokenVoice};

use engine::{Listener, Speaker, VoiceEvent, VoiceEventSender};
use speech_text::{Language, SentenceSplitter};

pub use models::{DOWNLOAD_BYTES, VoiceModels};

#[derive(Clone, Copy, Debug, PartialEq, Eq, RegisterSetting)]
pub struct VoiceChatSettings {
    pub spoken_answers: bool,
    pub send_after_pause: bool,
    pub voice: SpokenVoice,
}

impl Settings for VoiceChatSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let content = content.voice_chat.unwrap_or_default();
        Self {
            spoken_answers: content.spoken_answers.unwrap_or(true),
            send_after_pause: content.send_after_pause.unwrap_or(true),
            voice: content.voice.unwrap_or_default(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceStatus {
    Starting,
    Listening,
    Hearing,
    Speaking,
}

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceSessionEvent {
    /// The person finished talking.
    Said {
        text: String,
        /// They talked through a spoken answer, which has been silenced.
        interrupted: bool,
    },
    Failed(SharedString),
}

/// One spoken conversation. Dropping it closes the microphone and removes the
/// models from memory.
pub struct VoiceSession {
    listener: Option<Listener>,
    speaker: Option<Speaker>,
    devices: Option<VoiceDevices>,
    events: VoiceEventSender,
    models: VoiceModels,
    is_ready: bool,
    is_hearing: bool,
    interrupted: bool,
    preview: SharedString,
    splitter: SentenceSplitter,
    /// Sentences handed to the voice that did not come back as sound yet.
    sentences_in_progress: usize,
    language: Language,
    _handle_events: Task<()>,
    _watch_playback: Option<Task<()>>,
}

impl EventEmitter<VoiceSessionEvent> for VoiceSession {}

impl VoiceSession {
    pub fn new(models: VoiceModels, cx: &mut Context<Self>) -> Self {
        let (events, mut received) = mpsc::unbounded();
        Self {
            listener: None,
            speaker: None,
            devices: None,
            events,
            models,
            is_ready: false,
            is_hearing: false,
            interrupted: false,
            preview: SharedString::default(),
            splitter: SentenceSplitter::default(),
            sentences_in_progress: 0,
            language: Language::default(),
            _handle_events: cx.spawn(async move |this, cx| {
                while let Some(event) = received.next().await {
                    if this
                        .update(cx, |this, cx| this.handle_event(event, cx))
                        .is_err()
                    {
                        break;
                    }
                }
            }),
            _watch_playback: None,
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let events = self.events.clone();
        let listener =
            Listener::start(self.models.clone(), VOICE_INPUT_SAMPLE_RATE, events.clone())?;
        let microphone = listener.audio();
        self.devices = Some(VoiceDevices::open(
            move |audio| match audio {
                Ok(samples) => {
                    if microphone.send(samples).is_err() {
                        log::debug!("voice: microphone audio arrived after listening stopped");
                    }
                }
                Err(error) => {
                    if events
                        .unbounded_send(VoiceEvent::Failed(format!("{error:#}")))
                        .is_err()
                    {
                        log::debug!("voice: {error:#}");
                    }
                }
            },
            cx,
        )?);
        self.listener = Some(listener);
        if VoiceChatSettings::get_global(cx).spoken_answers {
            self.start_speaker()?;
        }
        Ok(())
    }

    fn start_speaker(&mut self) -> Result<()> {
        if self.speaker.is_none() {
            self.speaker = Some(Speaker::start(self.models.clone(), self.events.clone())?);
        }
        Ok(())
    }

    pub fn status(&self) -> VoiceStatus {
        if !self.is_ready {
            VoiceStatus::Starting
        } else if self.is_hearing {
            VoiceStatus::Hearing
        } else if self.is_speaking() {
            VoiceStatus::Speaking
        } else {
            VoiceStatus::Listening
        }
    }

    /// The words heard so far in the current turn.
    pub fn preview(&self) -> &SharedString {
        &self.preview
    }

    fn is_speaking(&self) -> bool {
        self.sentences_in_progress > 0
            || self
                .devices
                .as_ref()
                .is_some_and(|devices| devices.player().is_playing())
    }

    fn set_playback_paused(&self, paused: bool) {
        if let Some(devices) = &self.devices {
            devices.player().set_paused(paused);
        }
    }

    /// Reads a further piece of a streamed Markdown answer aloud.
    pub fn answer(&mut self, text: &str, cx: &mut Context<Self>) {
        let sentences = self.splitter.push(text);
        self.say(sentences, cx);
    }

    pub fn finish_answer(&mut self, cx: &mut Context<Self>) {
        let sentences = self.splitter.finish();
        self.say(sentences, cx);
    }

    pub fn stop_speaking(&mut self, cx: &mut Context<Self>) {
        self.splitter = SentenceSplitter::default();
        self.sentences_in_progress = 0;
        if let Some(speaker) = &self.speaker {
            speaker.interrupt();
        }
        if let Some(devices) = &self.devices {
            devices.player().clear();
        }
        cx.notify();
    }

    fn say(&mut self, sentences: Vec<String>, cx: &mut Context<Self>) {
        let settings = *VoiceChatSettings::get_global(cx);
        if sentences.is_empty() || !settings.spoken_answers {
            return;
        }
        if let Err(error) = self.start_speaker() {
            self.fail(format!("{error:#}"), cx);
            return;
        }
        let Some(speaker) = &self.speaker else {
            return;
        };
        for sentence in sentences {
            self.language = Language::detect(&sentence).unwrap_or(self.language);
            if let Err(error) = speaker.say(sentence, self.language, settings.voice) {
                self.fail(format!("{error:#}"), cx);
                return;
            }
            self.sentences_in_progress += 1;
        }
        cx.notify();
    }

    fn handle_event(&mut self, event: VoiceEvent, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Ready => self.is_ready = true,
            VoiceEvent::SpeechStarted => {
                self.is_hearing = true;
                self.interrupted = self.is_speaking();
                self.set_playback_paused(true);
            }
            VoiceEvent::Preview(text) => self.preview = text.into(),
            VoiceEvent::TurnEnded(text) => {
                self.is_hearing = false;
                self.preview = SharedString::default();
                let interrupted = std::mem::take(&mut self.interrupted);
                if !text.is_empty() {
                    if interrupted {
                        self.stop_speaking(cx);
                    }
                    self.language = Language::detect(&text).unwrap_or(self.language);
                    cx.emit(VoiceSessionEvent::Said { text, interrupted });
                }
                // After a cough the answer goes on where it was.
                self.set_playback_paused(false);
            }
            VoiceEvent::Speech {
                answer,
                samples,
                sample_rate,
            } => {
                let is_current = self
                    .speaker
                    .as_ref()
                    .is_some_and(|speaker| speaker.current_answer() == answer);
                if is_current {
                    self.sentences_in_progress = self.sentences_in_progress.saturating_sub(1);
                    if let Some(devices) = &self.devices {
                        devices.player().play(samples, sample_rate);
                        self.watch_playback(cx);
                    }
                }
            }
            VoiceEvent::Failed(error) => self.fail(error, cx),
        }
        cx.notify();
    }

    /// Playback ends without an event, so the shown status is refreshed.
    fn watch_playback(&mut self, cx: &mut Context<Self>) {
        self._watch_playback = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(200))
                    .await;
                let is_speaking = this.update(cx, |this, cx| {
                    let is_speaking = this.is_speaking();
                    if !is_speaking {
                        cx.notify();
                    }
                    is_speaking
                });
                if !is_speaking.unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        log::error!("voice: {error}");
        cx.emit(VoiceSessionEvent::Failed(error.into()));
    }
}
