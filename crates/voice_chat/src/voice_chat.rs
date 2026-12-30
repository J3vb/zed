//! Talking with an agent: speech becomes text for the message box, and the
//! answer is read aloud. All speech models run locally.

mod commands;
mod engine;
mod models;
mod speech_text;
mod task_request;

use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU32, Ordering},
    },
    time::{Duration, Instant},
};

use anyhow::Result;
use audio::{
    MicrophoneError, VOICE_INPUT_SAMPLE_RATE, VoiceMicrophone, VoiceSpeaker as SpeakerDevice,
};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Global, SharedString, Task};
use settings::{RegisterSetting, Settings, SpokenVoice};

use engine::{Listener, Speaker, VoiceEvent, VoiceEventSender};
use speech_text::{Language, SentenceSplitter};

pub use commands::is_stop_command;
pub use models::{DOWNLOAD_BYTES, VoiceModels};
pub use speech_text::without_markup;
pub use task_request::{
    MentionedProject, Names, TaskReply, TaskRequest, find_project, parse_task_reply,
    parse_task_request,
};

/// For `zed_actions::OpenSettingsAt`.
pub const SETTINGS_PATH: &str = "voice_chat";

const REFRESH_INTERVAL: Duration = Duration::from_millis(80);
const SOUND_BARS: usize = 24;
/// Height of a bar when it is silent and when it is loud.
const BAR_HEIGHT: std::ops::RangeInclusive<u8> = 2..=20;

#[derive(Clone, Debug, PartialEq, Eq, RegisterSetting)]
pub struct VoiceChatSettings {
    pub ask_before_starting_tasks: bool,
    /// The id of an agent, or `None` for the one that was used last.
    pub agent_for_tasks: Option<String>,
    pub tell_about_tasks: bool,
    pub spoken_answers: bool,
    pub voice: SpokenVoice,
    /// `None` keeps the microphone on.
    pub stop_after_silence: Option<Duration>,
}

impl Settings for VoiceChatSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let content = content.voice_chat.clone().unwrap_or_default();
        let minutes = content.stop_after_silence_minutes.unwrap_or(5);
        Self {
            ask_before_starting_tasks: content.ask_before_starting_tasks.unwrap_or(true),
            agent_for_tasks: content.agent_for_tasks,
            tell_about_tasks: content.tell_about_tasks.unwrap_or(true),
            spoken_answers: content.spoken_answers.unwrap_or(true),
            voice: content.voice.unwrap_or_default(),
            stop_after_silence: (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceMode {
    /// Speech becomes text in the message box and nothing else.
    Dictation,
    /// What was said is sent after a pause, and answers are read aloud.
    Conversation,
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
    /// The words heard so far in the current turn.
    Hearing(SharedString),
    /// The person finished talking.
    Said {
        text: String,
        /// They talked through a spoken answer, which has been silenced.
        interrupted: bool,
    },
    /// The person stopped, but there were no words in it.
    Unclear {
        /// Whether it was long enough to be somebody talking.
        was_speech: bool,
    },
    /// Nothing happened for as long as the settings allow.
    Silent,
    NoMicrophone(MicrophoneError),
    Failed(SharedString),
}

/// One spoken conversation. Dropping it closes the microphone and removes the
/// models from memory.
pub struct VoiceSession {
    mode: VoiceMode,
    listener: Option<Listener>,
    speaker: Option<Speaker>,
    speaker_device: Option<SpeakerDevice>,
    microphone: Option<VoiceMicrophone>,
    events: VoiceEventSender,
    models: VoiceModels,
    is_ready: bool,
    is_hearing: bool,
    is_muted: Arc<AtomicBool>,
    interrupted: bool,
    splitter: SentenceSplitter,
    /// Sentences handed to the voice that did not come back as sound yet.
    sentences_in_progress: usize,
    language: Language,
    microphone_level: Arc<AtomicU32>,
    bars: VecDeque<u8>,
    was_speaking: bool,
    last_activity: Instant,
    _handle_events: Task<()>,
    _refresh: Task<()>,
}

impl EventEmitter<VoiceSessionEvent> for VoiceSession {}

impl VoiceSession {
    pub fn new(mode: VoiceMode, models: VoiceModels, cx: &mut Context<Self>) -> Self {
        let (events, mut received) = mpsc::unbounded();
        Self {
            mode,
            listener: None,
            speaker: None,
            speaker_device: None,
            microphone: None,
            events,
            models,
            is_ready: false,
            is_hearing: false,
            is_muted: Arc::new(AtomicBool::new(false)),
            interrupted: false,
            splitter: SentenceSplitter::default(),
            sentences_in_progress: 0,
            language: Language::default(),
            microphone_level: Arc::new(AtomicU32::new(0)),
            bars: std::iter::repeat_n(*BAR_HEIGHT.start(), SOUND_BARS).collect(),
            was_speaking: false,
            last_activity: cx.background_executor().now(),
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
            _refresh: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(REFRESH_INTERVAL).await;
                    if this.update(cx, |this, cx| this.refresh(cx)).is_err() {
                        break;
                    }
                }
            }),
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) -> Result<()> {
        let events = self.events.clone();
        let listener =
            Listener::start(self.models.clone(), VOICE_INPUT_SAMPLE_RATE, events.clone())?;
        if self.speaks(cx) {
            self.start_speaker(cx)?;
        }
        let audio = listener.audio();
        let is_muted = self.is_muted.clone();
        let level = self.microphone_level.clone();
        self.microphone = Some(VoiceMicrophone::open(
            self.speaker_device.as_ref(),
            move |heard| match heard {
                Ok(mut samples) => {
                    if is_muted.load(Ordering::Relaxed) {
                        // Silence instead of nothing, so a turn still ends.
                        samples.fill(0.);
                    }
                    level.fetch_max(
                        audio::loudness(samples.iter().copied()).to_bits(),
                        Ordering::Relaxed,
                    );
                    if audio.send(samples).is_err() {
                        log::debug!("voice: microphone audio arrived after listening stopped");
                    }
                }
                Err(error) => {
                    if events
                        .unbounded_send(VoiceEvent::NoMicrophone(error))
                        .is_err()
                    {
                        log::debug!("voice: the microphone failed after listening stopped");
                    }
                }
            },
            cx,
        )?);
        self.listener = Some(listener);
        Ok(())
    }

    fn speaks(&self, cx: &App) -> bool {
        self.mode == VoiceMode::Conversation && VoiceChatSettings::get_global(cx).spoken_answers
    }

    fn start_speaker(&mut self, cx: &mut App) -> Result<()> {
        if self.speaker_device.is_none() {
            self.speaker_device = Some(SpeakerDevice::open(cx)?);
        }
        if self.speaker.is_none() {
            self.speaker = Some(Speaker::start(self.models.clone(), self.events.clone())?);
        }
        Ok(())
    }

    pub fn mode(&self) -> VoiceMode {
        self.mode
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

    pub fn is_muted(&self) -> bool {
        self.is_muted.load(Ordering::Relaxed)
    }

    pub fn set_muted(&mut self, muted: bool, cx: &mut Context<Self>) {
        self.is_muted.store(muted, Ordering::Relaxed);
        self.last_activity = cx.background_executor().now();
        cx.notify();
    }

    /// The recent loudness, as heights in pixels.
    pub fn bars(&self) -> impl Iterator<Item = u8> {
        self.bars.iter().copied()
    }

    /// Keeps the microphone on while the agent is busy.
    pub fn stay_on(&mut self, cx: &App) {
        self.last_activity = cx.background_executor().now();
    }

    fn is_speaking(&self) -> bool {
        self.sentences_in_progress > 0
            || self
                .speaker_device
                .as_ref()
                .is_some_and(|device| device.player().is_playing())
    }

    fn set_playback_paused(&self, paused: bool) {
        if let Some(device) = &self.speaker_device {
            device.player().set_paused(paused);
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
        if let Some(device) = &self.speaker_device {
            device.player().clear();
        }
        cx.notify();
    }

    /// Says something that is not part of an answer, in the language of the
    /// person.
    pub fn tell(&mut self, dutch: String, english: String, cx: &mut Context<Self>) {
        let sentence = match self.language {
            Language::Dutch => dutch,
            Language::English => english,
        };
        self.say(vec![sentence], cx);
    }

    fn say(&mut self, sentences: Vec<String>, cx: &mut Context<Self>) {
        if sentences.is_empty() || !self.speaks(cx) {
            return;
        }
        if let Err(error) = self.start_speaker(cx) {
            self.fail(format!("{error:#}"), cx);
            return;
        }
        let Some(speaker) = &self.speaker else {
            return;
        };
        let voice = VoiceChatSettings::get_global(cx).voice;
        for sentence in sentences {
            self.language = Language::detect(&sentence).unwrap_or(self.language);
            if let Err(error) = speaker.say(sentence, self.language, voice) {
                self.fail(format!("{error:#}"), cx);
                return;
            }
            self.sentences_in_progress += 1;
        }
        cx.notify();
    }

    fn handle_event(&mut self, event: VoiceEvent, cx: &mut Context<Self>) {
        match event {
            VoiceEvent::Ready => {
                self.is_ready = true;
                self.last_activity = cx.background_executor().now();
            }
            VoiceEvent::SpeechStarted => {
                self.is_hearing = true;
                self.interrupted = self.is_speaking();
                self.set_playback_paused(true);
            }
            VoiceEvent::Preview(text) => cx.emit(VoiceSessionEvent::Hearing(text.into())),
            VoiceEvent::TurnEnded { text, was_speech } => {
                self.is_hearing = false;
                let interrupted = std::mem::take(&mut self.interrupted);
                let is_message = !text.is_empty()
                    && (self.mode == VoiceMode::Dictation || !commands::is_only_hesitation(&text));
                if !is_message {
                    cx.emit(VoiceSessionEvent::Unclear { was_speech });
                } else {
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
                    if let Some(device) = &self.speaker_device {
                        device.player().play(samples, sample_rate);
                    }
                }
            }
            VoiceEvent::NoMicrophone(error) => cx.emit(VoiceSessionEvent::NoMicrophone(error)),
            VoiceEvent::Failed(error) => self.fail(error, cx),
        }
        cx.notify();
    }

    /// Loudness, the end of playback and silence come without an event.
    fn refresh(&mut self, cx: &mut Context<Self>) {
        let is_speaking = self.is_speaking();
        let heard = f32::from_bits(self.microphone_level.swap(0, Ordering::Relaxed));
        let level = if is_speaking && !self.is_hearing {
            self.speaker_device
                .as_ref()
                .map_or(0., |device| device.player().level())
        } else {
            heard
        };
        let bars = self.bars.clone();
        self.bars.pop_front();
        self.bars.push_back(bar_height(level));
        if self.bars != bars || is_speaking != self.was_speaking {
            cx.notify();
        }
        self.was_speaking = is_speaking;

        let now = cx.background_executor().now();
        if is_speaking || self.is_hearing || !self.is_ready {
            self.last_activity = now;
        } else if VoiceChatSettings::get_global(cx)
            .stop_after_silence
            .is_some_and(|limit| now.duration_since(self.last_activity) >= limit)
        {
            self.last_activity = now;
            cx.emit(VoiceSessionEvent::Silent);
        }
    }

    fn fail(&mut self, error: String, cx: &mut Context<Self>) {
        log::error!("voice: {error}");
        cx.emit(VoiceSessionEvent::Failed(error.into()));
    }
}

/// Speech is far quieter than the loudest possible sound, so the scale is
/// logarithmic. Below -50 dB counts as silence, so an idle bar stays still.
fn bar_height(level: f32) -> u8 {
    let decibels = 20. * level.max(f32::EPSILON).log10();
    let loudness = ((decibels + 50.) / 35.).clamp(0., 1.);
    let (low, high) = (f32::from(*BAR_HEIGHT.start()), f32::from(*BAR_HEIGHT.end()));
    (low + loudness * (high - low)).round() as u8
}

/// Lets the person hear a voice in the settings.
pub struct VoiceSample {
    speaker: Speaker,
    device: SpeakerDevice,
    _play: Task<()>,
}

/// Keeps the sample alive while it plays.
struct CurrentSample {
    _sample: Option<Entity<VoiceSample>>,
}

impl Global for CurrentSample {}

impl VoiceSample {
    pub fn play(voice: SpokenVoice, cx: &mut App) -> Result<()> {
        cx.set_global(CurrentSample { _sample: None });
        let (events, mut received) = mpsc::unbounded();
        let speaker = Speaker::start(VoiceModels::in_data_dir(), events)?;
        let sentences = [
            ("Hello, this is how I sound.", Language::English),
            ("En zo klink ik in het Nederlands.", Language::Dutch),
        ];
        for (sentence, language) in sentences {
            speaker.say(sentence.into(), language, voice)?;
        }
        let device = SpeakerDevice::open(cx)?;
        let sample = cx.new(|cx| Self {
            speaker,
            device,
            _play: cx.spawn(async move |this, cx| {
                for _ in sentences {
                    match received.next().await {
                        Some(VoiceEvent::Speech {
                            samples,
                            sample_rate,
                            ..
                        }) => {
                            let played = this.update(cx, |this: &mut Self, _| {
                                this.device.player().play(samples, sample_rate)
                            });
                            if played.is_err() {
                                return;
                            }
                        }
                        Some(VoiceEvent::Failed(error)) => {
                            log::error!("voice sample: {error}");
                            break;
                        }
                        _ => break,
                    }
                }
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(300))
                        .await;
                    match this.update(cx, |this, _| this.device.player().is_playing()) {
                        Ok(true) => {}
                        Ok(false) => break,
                        Err(_) => return,
                    }
                }
                cx.update(|cx| cx.set_global(CurrentSample { _sample: None }));
            }),
        });
        cx.set_global(CurrentSample {
            _sample: Some(sample),
        });
        Ok(())
    }
}

impl Drop for VoiceSample {
    fn drop(&mut self) {
        self.speaker.interrupt();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use std::{cell::RefCell, rc::Rc};

    fn session(mode: VoiceMode, cx: &mut TestAppContext) -> Entity<VoiceSession> {
        cx.update(|cx| {
            let store = settings::SettingsStore::test(cx);
            cx.set_global(store);
        });
        cx.new(|cx| VoiceSession::new(mode, VoiceModels::new("missing".into()), cx))
    }

    #[gpui::test]
    async fn stops_after_silence_but_not_while_the_agent_works(cx: &mut TestAppContext) {
        let session = session(VoiceMode::Conversation, cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let events = events.clone();
            cx.subscribe(&session, move |_, event: &VoiceSessionEvent, _| {
                events.borrow_mut().push(event.clone())
            })
            .detach();
        });
        session.update(cx, |session, cx| {
            session.handle_event(VoiceEvent::Ready, cx)
        });

        cx.executor().advance_clock(Duration::from_secs(4 * 60));
        session.update(cx, |session, cx| session.stay_on(cx));
        cx.executor().advance_clock(Duration::from_secs(4 * 60));
        assert_eq!(*events.borrow(), []);

        cx.executor().advance_clock(Duration::from_secs(61));
        assert_eq!(*events.borrow(), [VoiceSessionEvent::Silent]);
    }

    #[gpui::test]
    async fn tells_a_cough_from_unclear_speech(cx: &mut TestAppContext) {
        let session = session(VoiceMode::Conversation, cx);
        let events = Rc::new(RefCell::new(Vec::new()));
        cx.update(|cx| {
            let events = events.clone();
            cx.subscribe(&session, move |_, event: &VoiceSessionEvent, _| {
                events.borrow_mut().push(event.clone())
            })
            .detach();
        });
        session.update(cx, |session, cx| {
            session.handle_event(VoiceEvent::Ready, cx);
            for was_speech in [false, true] {
                session.handle_event(VoiceEvent::SpeechStarted, cx);
                assert_eq!(session.status(), VoiceStatus::Hearing);
                let text = String::new();
                session.handle_event(VoiceEvent::TurnEnded { text, was_speech }, cx);
                assert_eq!(session.status(), VoiceStatus::Listening);
            }
        });
        assert_eq!(
            *events.borrow(),
            [
                VoiceSessionEvent::Unclear { was_speech: false },
                VoiceSessionEvent::Unclear { was_speech: true },
            ]
        );
    }

    #[test]
    fn bars_stay_still_in_a_quiet_room() {
        assert_eq!(bar_height(0.), 2);
        assert_eq!(bar_height(0.002), 2);
        assert!((10..20).contains(&bar_height(0.05)));
        assert_eq!(bar_height(1.), 20);
    }
}
