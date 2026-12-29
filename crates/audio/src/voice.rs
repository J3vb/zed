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
    audio_pipeline::{Audio, BUFFER_SIZE, open_input_stream, open_output_stream},
};

/// Sample rate of the mono microphone audio delivered by [`VoiceDevices`].
pub const VOICE_INPUT_SAMPLE_RATE: u32 = SAMPLE_RATE.get();

/// The microphone and speaker for one spoken conversation. What the speaker
/// plays is removed from the microphone signal, so a spoken answer is not heard
/// as the person talking. Both devices close when this is dropped.
pub struct VoiceDevices {
    player: VoicePlayer,
    stop_microphone: Arc<AtomicBool>,
    _output: MixerDeviceSink,
    _output_errors: Task<()>,
}

impl VoiceDevices {
    /// `on_microphone` runs on the microphone thread with short pieces of mono
    /// audio, and once with an error if the microphone stops.
    pub fn open(
        mut on_microphone: impl FnMut(Result<Vec<f32>>) + Send + 'static,
        cx: &mut App,
    ) -> Result<Self> {
        let settings = AudioSettings::get_global(cx);
        let input_device = settings.input_audio_device.clone();
        let output_device = settings.output_audio_device.clone();
        let mut echo_canceller = Audio::default().echo_canceller;

        let (error_sender, mut errors) = mpsc::unbounded();
        let (output, mixer) =
            open_output_stream(output_device, echo_canceller.clone(), move |error| {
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

        let stop_microphone = Arc::new(AtomicBool::new(false));
        std::thread::Builder::new()
            .name("VoiceMicrophone".into())
            .spawn({
                let stop = stop_microphone.clone();
                move || {
                    let microphone = match open_input_stream(input_device) {
                        Ok(microphone) => microphone,
                        Err(error) => {
                            on_microphone(Err(error.context("Couldn't open the microphone")));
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
                            on_microphone(Err(anyhow::anyhow!("The microphone stopped")));
                            return;
                        }
                        if let Err(error) = echo_canceller.process_stream(&mut frame)
                            && !logged_echo_error
                        {
                            logged_echo_error = true;
                            log::error!("voice echo cancellation: {error:#}");
                        }
                        on_microphone(Ok(frame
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

        Ok(Self {
            player,
            stop_microphone,
            _output: output,
            _output_errors: output_errors,
        })
    }

    pub fn player(&self) -> &VoicePlayer {
        &self.player
    }
}

impl Drop for VoiceDevices {
    fn drop(&mut self) {
        self.stop_microphone.store(true, Ordering::Relaxed);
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

    fn source(&self) -> impl Source + Send + 'static {
        VoiceSource {
            queue: self.queue.clone(),
            is_paused: self.is_paused.clone(),
        }
    }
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

        player.set_paused(true);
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
}
