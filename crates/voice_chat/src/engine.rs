//! Runs the speech models on their own threads. Everything crosses the thread
//! boundary as plain data, so the same messages can cross the network.

use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result};
use futures::channel::mpsc as async_mpsc;
use parking_lot::Mutex;
use settings::SpokenVoice;
use sherpa_onnx::{
    GenerationConfig, LinearResampler, OfflineRecognizer, OfflineRecognizerConfig, OfflineTts,
    OfflineTtsConfig, SileroVadModelConfig, VadModelConfig, VoiceActivityDetector,
};

use crate::{models::VoiceModels, speech_text::Language};

/// All the listening model needs, so audio for another computer is sent at this rate.
pub const LISTENING_SAMPLE_RATE: u32 = 16_000;
const LISTENING_RATE: i32 = LISTENING_SAMPLE_RATE as i32;
/// Kept from before speech was noticed, so the first word is not clipped.
const LEAD_IN_SAMPLES: usize = LISTENING_RATE as usize / 2;
/// A pause this long means the person has finished talking.
const END_OF_TURN_SECONDS: f32 = 0.9;
const LONGEST_TURN_SECONDS: f32 = 60.;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(600);

#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    Ready,
    SpeechStarted,
    /// What was said so far. Later previews can change earlier words.
    Preview(String),
    /// The full turn, or empty when it held no words, such as a cough.
    TurnEnded(String),
    Speech {
        /// The answer this belongs to, see [`VoiceCommand::StartAnswer`].
        answer: u64,
        samples: Vec<f32>,
        sample_rate: u32,
    },
    Failed(String),
}

/// What a conversation asks of the speech models.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceCommand {
    /// Mono microphone audio.
    Audio(Vec<f32>),
    /// Loads the voice early, so the first answer starts sooner.
    PrepareVoice,
    Say {
        answer: u64,
        text: String,
        language: Language,
        voice: SpokenVoice,
    },
    /// Drops everything still to be said for answers before this one.
    StartAnswer(u64),
}

/// Answers with [`VoiceEvent`]s on the channel it was started with.
pub trait VoiceEngine: Send + Sync {
    fn send(&self, command: VoiceCommand) -> Result<()>;
}

/// The speech models on this computer. They leave memory when this is dropped.
pub struct LocalVoiceEngine {
    models: VoiceModels,
    events: VoiceEventSender,
    listener: Listener,
    speaker: Mutex<Option<Speaker>>,
}

impl LocalVoiceEngine {
    pub fn start(models: VoiceModels, sample_rate: u32, events: VoiceEventSender) -> Result<Self> {
        Ok(Self {
            listener: Listener::start(models.clone(), sample_rate, events.clone())?,
            speaker: Mutex::new(None),
            models,
            events,
        })
    }

    fn with_speaker(&self, use_speaker: impl FnOnce(&Speaker) -> Result<()>) -> Result<()> {
        let mut speaker = self.speaker.lock();
        if speaker.is_none() {
            *speaker = Some(Speaker::start(self.models.clone(), self.events.clone())?);
        }
        speaker.as_ref().map_or(Ok(()), use_speaker)
    }
}

impl VoiceEngine for LocalVoiceEngine {
    fn send(&self, command: VoiceCommand) -> Result<()> {
        match command {
            VoiceCommand::Audio(samples) => self
                .listener
                .audio
                .send(samples)
                .context("Listening stopped"),
            VoiceCommand::PrepareVoice => self.with_speaker(|_| Ok(())),
            VoiceCommand::Say {
                answer,
                text,
                language,
                voice,
            } => self.with_speaker(|speaker| {
                speaker
                    .sentences
                    .send(Sentence {
                        answer,
                        text,
                        language,
                        voice,
                    })
                    .context("The voice stopped working")
            }),
            VoiceCommand::StartAnswer(answer) => self.with_speaker(|speaker| {
                speaker.current_answer.store(answer, Ordering::Relaxed);
                Ok(())
            }),
        }
    }
}

pub type VoiceEventSender = async_mpsc::UnboundedSender<VoiceEvent>;

struct Listener {
    audio: mpsc::Sender<Vec<f32>>,
}

impl Listener {
    fn start(models: VoiceModels, sample_rate: u32, events: VoiceEventSender) -> Result<Self> {
        let (audio, received) = mpsc::channel();
        spawn_worker("VoiceListener", events, move |events| {
            ListenerWorker::new(&models, sample_rate)?.run(received, events)
        })?;
        Ok(Self { audio })
    }
}

/// Brings microphone audio down to [`LISTENING_SAMPLE_RATE`].
pub struct ListeningResampler(LinearResampler);

impl ListeningResampler {
    pub fn new(sample_rate: u32) -> Result<Self> {
        LinearResampler::create(i32::try_from(sample_rate)?, LISTENING_RATE)
            .map(Self)
            .context("Couldn't convert the microphone audio")
    }

    pub fn resample(&self, samples: &[f32]) -> Vec<f32> {
        self.0.resample(samples, false)
    }
}

struct ListenerWorker {
    recognizer: OfflineRecognizer,
    turns: VoiceActivityDetector,
    resampler: Option<ListeningResampler>,
    /// The current turn, or the lead-in while nobody talks.
    heard: Vec<f32>,
    is_talking: bool,
}

impl ListenerWorker {
    fn new(models: &VoiceModels, sample_rate: u32) -> Result<Self> {
        let mut config = OfflineRecognizerConfig::default();
        config.model_config.transducer.encoder = models.listening("encoder.int8.onnx");
        config.model_config.transducer.decoder = models.listening("decoder.int8.onnx");
        config.model_config.transducer.joiner = models.listening("joiner.int8.onnx");
        config.model_config.tokens = models.listening("tokens.txt");
        config.model_config.model_type = Some("nemo_transducer".into());
        config.model_config.num_threads = model_threads();
        let recognizer =
            OfflineRecognizer::create(&config).context("Couldn't load the listening model")?;

        let turns = VoiceActivityDetector::create(
            &VadModelConfig {
                silero_vad: SileroVadModelConfig {
                    model: models.turn_detection(),
                    threshold: 0.5,
                    min_silence_duration: END_OF_TURN_SECONDS,
                    min_speech_duration: 0.25,
                    window_size: 512,
                    max_speech_duration: LONGEST_TURN_SECONDS,
                },
                sample_rate: LISTENING_RATE,
                num_threads: 1,
                ..Default::default()
            },
            LONGEST_TURN_SECONDS + 10.,
        )
        .context("Couldn't load the model that hears when you talk")?;

        let resampler = (sample_rate != LISTENING_SAMPLE_RATE)
            .then(|| ListeningResampler::new(sample_rate))
            .transpose()?;
        Ok(Self {
            recognizer,
            turns,
            resampler,
            heard: Vec::new(),
            is_talking: false,
        })
    }

    fn run(mut self, received: mpsc::Receiver<Vec<f32>>, events: &VoiceEventSender) -> Result<()> {
        events.unbounded_send(VoiceEvent::Ready)?;
        let mut last_preview = Instant::now();
        let mut preview_interval = PREVIEW_INTERVAL;
        while let Ok(samples) = received.recv() {
            self.hear(samples, events)?;
            // Catch up first: recognizing takes longer than one piece of audio.
            while let Ok(samples) = received.try_recv() {
                self.hear(samples, events)?;
            }
            if self.is_talking && last_preview.elapsed() >= preview_interval {
                let started = Instant::now();
                let text = self.recognize();
                if !text.is_empty() {
                    events.unbounded_send(VoiceEvent::Preview(text))?;
                }
                last_preview = Instant::now();
                // Long turns take longer to recognize; leave half the time free.
                preview_interval = PREVIEW_INTERVAL.max(started.elapsed() * 2);
            }
        }
        Ok(())
    }

    fn hear(&mut self, samples: Vec<f32>, events: &VoiceEventSender) -> Result<()> {
        let samples = match &self.resampler {
            Some(resampler) => resampler.resample(&samples),
            None => samples,
        };
        self.turns.accept_waveform(&samples);
        self.heard.extend_from_slice(&samples);

        if !self.is_talking && self.turns.detected() {
            self.is_talking = true;
            events.unbounded_send(VoiceEvent::SpeechStarted)?;
        }
        if !self.turns.is_empty() {
            while !self.turns.is_empty() {
                self.turns.pop();
            }
            if self.is_talking {
                let text = self.recognize();
                self.heard.clear();
                self.is_talking = false;
                events.unbounded_send(VoiceEvent::TurnEnded(text))?;
            }
        } else if self.is_talking && !self.turns.detected() {
            // Too short to count as speech, so no segment will follow.
            self.is_talking = false;
            events.unbounded_send(VoiceEvent::TurnEnded(String::new()))?;
        }
        if !self.is_talking && self.heard.len() > LEAD_IN_SAMPLES {
            self.heard.drain(..self.heard.len() - LEAD_IN_SAMPLES);
        }
        Ok(())
    }

    fn recognize(&self) -> String {
        let stream = self.recognizer.create_stream();
        stream.accept_waveform(LISTENING_RATE, &self.heard);
        self.recognizer.decode(&stream);
        stream
            .get_result()
            .map(|result| result.text.trim().to_string())
            .unwrap_or_default()
    }
}

struct Sentence {
    answer: u64,
    text: String,
    language: Language,
    voice: SpokenVoice,
}

struct Speaker {
    sentences: mpsc::Sender<Sentence>,
    current_answer: Arc<AtomicU64>,
}

impl Speaker {
    fn start(models: VoiceModels, events: VoiceEventSender) -> Result<Self> {
        let (sentences, received) = mpsc::channel::<Sentence>();
        let current_answer = Arc::new(AtomicU64::new(0));
        spawn_worker("VoiceSpeaker", events, {
            let current_answer = current_answer.clone();
            move |events| {
                let speech = load_speech(&models)?;
                while let Ok(sentence) = received.recv() {
                    let is_current = {
                        let current_answer = current_answer.clone();
                        let answer = sentence.answer;
                        move || current_answer.load(Ordering::Relaxed) == answer
                    };
                    if !is_current() {
                        continue;
                    }
                    let config = GenerationConfig {
                        sid: sentence.voice as i32,
                        speed: 1.05,
                        num_steps: 8,
                        extra: Some([("lang".into(), sentence.language.code().into())].into()),
                        ..Default::default()
                    };
                    let audio = speech.generate_with_config(
                        &sentence.text,
                        &config,
                        Some({
                            let is_current = is_current.clone();
                            move |_: &[f32], _: f32| is_current()
                        }),
                    );
                    if !is_current() {
                        continue;
                    }
                    let Some(audio) = audio else {
                        log::warn!("voice: a sentence could not be spoken");
                        continue;
                    };
                    events.unbounded_send(VoiceEvent::Speech {
                        answer: sentence.answer,
                        samples: audio.samples().to_vec(),
                        sample_rate: u32::try_from(audio.sample_rate())?,
                    })?;
                }
                Ok(())
            }
        })?;
        Ok(Self {
            sentences,
            current_answer,
        })
    }
}

fn load_speech(models: &VoiceModels) -> Result<OfflineTts> {
    let mut config = OfflineTtsConfig::default();
    let supertonic = &mut config.model.supertonic;
    supertonic.duration_predictor = models.speaking("duration_predictor.int8.onnx");
    supertonic.text_encoder = models.speaking("text_encoder.int8.onnx");
    supertonic.vector_estimator = models.speaking("vector_estimator.int8.onnx");
    supertonic.vocoder = models.speaking("vocoder.int8.onnx");
    supertonic.tts_json = models.speaking("tts.json");
    supertonic.unicode_indexer = models.speaking("unicode_indexer.bin");
    supertonic.voice_style = models.speaking("voice.bin");
    config.model.num_threads = model_threads();
    OfflineTts::create(&config).context("Couldn't load the voice")
}

fn model_threads() -> i32 {
    std::thread::available_parallelism()
        .map_or(4, |cores| cores.get() / 2)
        .clamp(1, 8) as i32
}

fn spawn_worker(
    name: &str,
    events: VoiceEventSender,
    work: impl FnOnce(&VoiceEventSender) -> Result<()> + Send + 'static,
) -> Result<()> {
    std::thread::Builder::new()
        .name(name.into())
        .spawn(move || {
            if let Err(error) = work(&events) {
                // A closed channel means the conversation ended, which is no failure.
                if !events.is_closed()
                    && events
                        .unbounded_send(VoiceEvent::Failed(format!("{error:#}")))
                        .is_err()
                {
                    log::debug!("voice conversation ended while reporting: {error:#}");
                }
            }
        })
        .context("Couldn't start the voice")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::StreamExt as _;

    /// Speaks a Dutch sentence with the real models and listens to it again.
    /// Set `ZED_VOICE_MODELS` to a folder where the models are installed.
    #[test]
    #[ignore = "needs the downloaded speech models"]
    fn understands_its_own_dutch_speech() -> Result<()> {
        let models = VoiceModels::new(std::env::var("ZED_VOICE_MODELS")?.into());
        anyhow::ensure!(models.is_installed(), "the speech models are missing");

        let (sender, mut events) = async_mpsc::unbounded();
        let engine = LocalVoiceEngine::start(models.clone(), LISTENING_SAMPLE_RATE, sender)?;
        engine.send(VoiceCommand::Say {
            answer: 0,
            text: "Maak een notitie over het zoekveld.".into(),
            language: Language::Dutch,
            voice: SpokenVoice::Voice7,
        })?;
        let (samples, sample_rate) = futures::executor::block_on(async {
            while let Some(event) = events.next().await {
                match event {
                    VoiceEvent::Speech {
                        samples,
                        sample_rate,
                        ..
                    } => return Ok((samples, sample_rate)),
                    VoiceEvent::Failed(error) => anyhow::bail!(error),
                    _ => {}
                }
            }
            anyhow::bail!("nothing was spoken")
        })?;

        let (sender, events) = async_mpsc::unbounded();
        let engine = LocalVoiceEngine::start(models, sample_rate, sender)?;
        let silence = vec![0.; sample_rate as usize * 2];
        for audio in [&silence, &samples, &silence] {
            for piece in audio.chunks(sample_rate as usize / 100) {
                engine.send(VoiceCommand::Audio(piece.to_vec()))?;
            }
        }
        drop(engine);
        let events = futures::executor::block_on(events.collect::<Vec<_>>());
        assert_eq!(events.first(), Some(&VoiceEvent::Ready));
        assert!(events.contains(&VoiceEvent::SpeechStarted), "{events:?}");
        let Some(VoiceEvent::TurnEnded(text)) = events.last() else {
            anyhow::bail!("the turn did not end: {events:?}");
        };
        assert_eq!(text, "Maak een notitie over het zoekveld.");
        Ok(())
    }
}
