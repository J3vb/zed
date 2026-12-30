use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};

use anyhow::{Context as _, Result};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, AppContext as _, Task};
use parking_lot::Mutex;
use rodio::{ChannelCount, MixerDeviceSink, SampleRate, Source, nz};
use settings::Settings as _;

use crate::{
    AudioSettings, CHANNEL_COUNT, RodioExt as _, SAMPLE_RATE,
    audio_pipeline::{Audio, BUFFER_SIZE, EchoCanceller, open_input_stream, open_output_stream},
};

/// Sample rate of the mono microphone audio delivered by [`VoiceMicrophone`].
pub const VOICE_INPUT_SAMPLE_RATE: u32 = SAMPLE_RATE.get();

/// Why the microphone can't be used, for telling the person what to do.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum MicrophoneError {
    #[error("No microphone found")]
    NotFound,
    #[error("The microphone is blocked")]
    Blocked,
    #[error("{0}")]
    Other(String),
}

impl MicrophoneError {
    fn from_open_error(error: anyhow::Error) -> Self {
        log::error!("voice: couldn't open the microphone: {error:#}");
        // rodio does not export its error type.
        if error.to_string() == "There is no input device" {
            return Self::NotFound;
        }
        let audio_error = error
            .chain()
            .find_map(|cause| cause.downcast_ref::<cpal::Error>());
        match audio_error {
            Some(error)
                if error.kind() == cpal::ErrorKind::PermissionDenied
                    || is_access_denied(&error.to_string()) =>
            {
                Self::Blocked
            }
            Some(error)
                if matches!(
                    error.kind(),
                    cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::HostUnavailable
                ) =>
            {
                Self::NotFound
            }
            _ => Self::Other(format!("Couldn't open the microphone: {error:#}")),
        }
    }
}

/// Windows reports a blocked microphone as `E_ACCESSDENIED`, which arrives here
/// only as text: the rest of the message is in the language of the system.
fn is_access_denied(message: &str) -> bool {
    message.contains("os error 5)") || message.contains("os error -2147024891)")
}

/// The microphone, open for one conversation. It closes when this is dropped.
pub struct VoiceMicrophone {
    stop: Arc<AtomicBool>,
}

impl VoiceMicrophone {
    /// `on_audio` runs on the microphone thread with short pieces of mono audio,
    /// and once with an error if the microphone stops. What `speaker` plays is
    /// removed from the signal, so a spoken answer is not heard as the person
    /// talking.
    pub fn open(
        speaker: Option<&VoiceSpeaker>,
        mut on_audio: impl FnMut(Result<Vec<f32>, MicrophoneError>) + Send + 'static,
        cx: &App,
    ) -> Result<Self> {
        let device = AudioSettings::get_global(cx).input_audio_device.clone();
        let mut echo_canceller = speaker.map_or_else(
            || Audio::default().echo_canceller,
            |speaker| speaker.echo_canceller.clone(),
        );
        let stop = Arc::new(AtomicBool::new(false));
        std::thread::Builder::new()
            .name("VoiceMicrophone".into())
            .spawn({
                let stop = stop.clone();
                move || {
                    let microphone = match open_input_stream(device) {
                        Ok(microphone) => microphone,
                        Err(error) => {
                            on_audio(Err(MicrophoneError::from_open_error(error)));
                            return;
                        }
                    };
                    let mut samples = microphone
                        .possibly_disconnected_channels_to_mono()
                        .constant_params(CHANNEL_COUNT, SAMPLE_RATE);
                    let mut frame = Vec::with_capacity(BUFFER_SIZE);
                    let mut logged_echo_error = false;
                    while !stop.load(Ordering::Relaxed) {
                        frame.clear();
                        frame.extend(
                            samples
                                .by_ref()
                                .take(BUFFER_SIZE)
                                .map(|sample| (sample.clamp(-1., 1.) * i16::MAX as f32) as i16),
                        );
                        if frame.len() < BUFFER_SIZE {
                            on_audio(Err(MicrophoneError::NotFound));
                            return;
                        }
                        if let Err(error) = echo_canceller.process_stream(&mut frame)
                            && !logged_echo_error
                        {
                            logged_echo_error = true;
                            log::error!("voice echo cancellation: {error:#}");
                        }
                        on_audio(Ok(frame
                            .chunks_exact(CHANNEL_COUNT.get() as usize)
                            .map(|channels| {
                                channels.iter().map(|sample| *sample as f32).sum::<f32>()
                                    / (channels.len() as f32 * i16::MAX as f32)
                            })
                            .collect()));
                    }
                }
            })
            .context("Couldn't start the microphone thread")?;
        Ok(Self { stop })
    }
}

impl Drop for VoiceMicrophone {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// The speaker for spoken answers. It closes when this is dropped.
pub struct VoiceSpeaker {
    player: VoicePlayer,
    echo_canceller: EchoCanceller,
    _output: MixerDeviceSink,
    _output_errors: Task<()>,
}

impl VoiceSpeaker {
    pub fn open(cx: &mut App) -> Result<Self> {
        let device = AudioSettings::get_global(cx).output_audio_device.clone();
        let echo_canceller = Audio::default().echo_canceller;
        let (error_sender, mut errors) = mpsc::unbounded();
        let (output, mixer) = open_output_stream(device, echo_canceller.clone(), move |error| {
            if error_sender.unbounded_send(error).is_err() {
                log::debug!("voice output closed while reporting an error");
            }
        })
        .context("Couldn't open the speaker")?;
        let output_errors = cx.background_spawn(async move {
            while let Some(error) = errors.next().await {
                log::error!("voice output: {error}");
            }
        });
        let player = VoicePlayer::default();
        mixer.add(player.source());
        Ok(Self {
            player,
            echo_canceller,
            _output: output,
            _output_errors: output_errors,
        })
    }

    pub fn player(&self) -> &VoicePlayer {
        &self.player
    }
}

/// Plays queued speech without gaps, and can fall silent at once.
#[derive(Clone, Default)]
pub struct VoicePlayer {
    queue: Arc<Mutex<VecDeque<f32>>>,
    is_paused: Arc<AtomicBool>,
}

impl VoicePlayer {
    pub fn play(&self, samples: Vec<f32>, sample_rate: u32) {
        let Some(sample_rate) = SampleRate::new(sample_rate) else {
            return;
        };
        let resampled = rodio::buffer::SamplesBuffer::new(nz!(1), sample_rate, samples)
            .constant_params(nz!(1), SAMPLE_RATE)
            .collect::<Vec<_>>();
        self.queue.lock().extend(resampled);
    }

    pub fn clear(&self) {
        self.queue.lock().clear();
    }

    pub fn set_paused(&self, paused: bool) {
        self.is_paused.store(paused, Ordering::Relaxed);
    }

    /// Also true while paused with speech left to play.
    pub fn is_playing(&self) -> bool {
        !self.queue.lock().is_empty()
    }

    /// How loud the speech is that plays now, from 0 to 1.
    pub fn level(&self) -> f32 {
        if self.is_paused.load(Ordering::Relaxed) {
            return 0.;
        }
        let queue = self.queue.lock();
        let shown = queue.len().min(SAMPLE_RATE.get() as usize / 20);
        loudness(queue.iter().take(shown).copied())
    }

    fn source(&self) -> impl Source + Send + 'static {
        VoiceSource {
            queue: self.queue.clone(),
            is_paused: self.is_paused.clone(),
        }
    }
}

/// The average loudness of some audio, from 0 to 1.
pub fn loudness(samples: impl ExactSizeIterator<Item = f32>) -> f32 {
    let count = samples.len();
    if count == 0 {
        return 0.;
    }
    (samples.map(|sample| sample * sample).sum::<f32>() / count as f32)
        .sqrt()
        .min(1.)
}

struct VoiceSource {
    queue: Arc<Mutex<VecDeque<f32>>>,
    is_paused: Arc<AtomicBool>,
}

impl Iterator for VoiceSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.is_paused.load(Ordering::Relaxed) {
            return Some(0.);
        }
        Some(self.queue.lock().pop_front().unwrap_or(0.))
    }
}

impl Source for VoiceSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        nz!(1)
    }

    fn sample_rate(&self) -> SampleRate {
        SAMPLE_RATE
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plays_queued_speech_then_silence_and_can_be_cleared() {
        let player = VoicePlayer::default();
        let mut source = player.source();
        assert_eq!(source.next(), Some(0.));

        player.play(vec![0.5; 480], SAMPLE_RATE.get());
        assert!(player.is_playing());
        assert_eq!(source.next(), Some(0.5));

        assert_eq!(player.level(), 0.5);
        player.set_paused(true);
        assert_eq!(player.level(), 0.);
        assert_eq!(source.next(), Some(0.));
        assert!(player.is_playing());
        player.set_paused(false);
        assert_eq!(source.next(), Some(0.5));

        player.clear();
        assert!(!player.is_playing());
        assert_eq!(source.next(), Some(0.));
    }

    #[test]
    fn resamples_to_the_output_rate() {
        let player = VoicePlayer::default();
        player.play(vec![0.25; 2205], 22050);
        let queued = player.queue.lock().len();
        assert!((4700..=4900).contains(&queued), "{queued} samples");
    }

    #[test]
    fn tells_why_the_microphone_does_not_open() {
        let error = |error: cpal::Error| {
            MicrophoneError::from_open_error(
                anyhow::Error::from(error).context("Couldn't open the microphone"),
            )
        };
        assert_eq!(
            error(cpal::Error::with_message(
                cpal::ErrorKind::BackendError,
                "Toegang geweigerd. (os error -2147024891)",
            )),
            MicrophoneError::Blocked
        );
        assert_eq!(
            error(cpal::ErrorKind::DeviceNotAvailable.into()),
            MicrophoneError::NotFound
        );
        assert!(matches!(
            error(cpal::ErrorKind::DeviceBusy.into()),
            MicrophoneError::Other(_)
        ));
    }
}
