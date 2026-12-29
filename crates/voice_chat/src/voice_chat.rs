//! Talking with an agent: speech becomes text for the message box, and the
//! answer is read aloud. All speech models run locally.

mod engine;
mod models;
mod speech_text;

use std::sync::Arc;

use anyhow::Result;
use audio::{VOICE_INPUT_SAMPLE_RATE, VoiceDevices};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, Context, EventEmitter, Global, SharedString, Task};
use settings::{RegisterSetting, Settings, SpokenVoice};

use speech_text::SentenceSplitter;

pub use engine::{
    LISTENING_SAMPLE_RATE, ListeningResampler, LocalVoiceEngine, VoiceCommand, VoiceEngine,
    VoiceEvent, VoiceEventSender,
};
pub use speech_text::Language;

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

impl VoiceStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Starting => "Getting ready…",
            Self::Listening => "Listening",
            Self::Hearing => "Hearing you",
            Self::Speaking => "Speaking",
        }
    }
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

/// Speech models on another computer, which are used instead of the ones here
/// while that computer is connected.
#[derive(Clone, Copy)]
pub struct RemoteVoice {
    pub is_connected: fn(&App) -> bool,
    /// Expects audio at [`VOICE_INPUT_SAMPLE_RATE`].
    pub start: fn(VoiceEventSender, &mut App) -> Result<Arc<dyn VoiceEngine>>,
}

impl Global for RemoteVoice {}

impl RemoteVoice {
    fn connected(cx: &App) -> Option<Self> {
        cx.try_global::<Self>()
            .copied()
            .filter(|remote| (remote.is_connected)(cx))
    }
}

/// False when the models have to be downloaded first.
pub fn is_ready_to_talk(cx: &App) -> bool {
    RemoteVoice::connected(cx).is_some() || VoiceModels::in_data_dir().is_installed()
}

/// One spoken conversation. Dropping it closes the microphone and removes the
/// models from memory.
pub struct VoiceSession {
    engine: Option<Arc<dyn VoiceEngine>>,
    devices: Option<VoiceDevices>,
    events: VoiceEventSender,
    answer: u64,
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
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (events, mut received) = mpsc::unbounded();
        Self {
            engine: None,
            devices: None,
            events,
            answer: 0,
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
        let engine: Arc<dyn VoiceEngine> = match RemoteVoice::connected(cx) {
            Some(remote) => (remote.start)(events.clone(), cx)?,
            None => Arc::new(LocalVoiceEngine::start(
                VoiceModels::in_data_dir(),
                VOICE_INPUT_SAMPLE_RATE,
                events.clone(),
            )?),
        };
        if VoiceChatSettings::get_global(cx).spoken_answers {
            engine.send(VoiceCommand::PrepareVoice)?;
        }
        let microphone = Arc::downgrade(&engine);
        self.devices = Some(VoiceDevices::open(
            move |audio| match audio {
                Ok(samples) => {
                    if let Some(engine) = microphone.upgrade()
                        && let Err(error) = engine.send(VoiceCommand::Audio(samples))
                    {
                        log::debug!("voice: microphone audio was not used: {error:#}");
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
        self.engine = Some(engine);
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
        self.answer += 1;
        if let Some(engine) = &self.engine
            && let Err(error) = engine.send(VoiceCommand::StartAnswer(self.answer))
        {
            log::error!("voice: {error:#}");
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
        let Some(engine) = self.engine.clone() else {
            return;
        };
        for text in sentences {
            self.language = Language::detect(&text).unwrap_or(self.language);
            let command = VoiceCommand::Say {
                answer: self.answer,
                text,
                language: self.language,
                voice: settings.voice,
            };
            if let Err(error) = engine.send(command) {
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
                if answer == self.answer {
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
