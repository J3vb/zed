//! Talking on the desktop while the speech models run on the laptop.

use std::{
    collections::VecDeque,
    sync::Arc,
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use audio::VOICE_INPUT_SAMPLE_RATE;
use base64::{Engine as _, prelude::BASE64_STANDARD};
use futures::channel::mpsc;
use gpui::App;
use personal_network::{Client, Request, Response, VoiceInput, VoiceOutput, VoiceStep};
use settings::SpokenVoice;
use strum::VariantArray as _;
use uuid::Uuid;
use voice_chat::{
    LISTENING_SAMPLE_RATE, Language, ListeningResampler, RemoteVoice, VoiceCommand, VoiceEngine,
    VoiceEvent, VoiceEventSender,
};

use crate::{Controller, Network};

/// Keeps a request well below the limit of 512 KB.
const MAX_AUDIO_PER_REQUEST: usize = LISTENING_SAMPLE_RATE as usize * 5;
/// Keeps an answer well below the frame limit of 8 MB.
const MAX_SPEECH_PER_RESPONSE: usize = 3 * 1024 * 1024;
const ABANDONED_AFTER: Duration = Duration::from_secs(10);

pub(crate) fn init(cx: &mut App) {
    cx.set_global(RemoteVoice {
        is_connected: |cx| {
            cx.try_global::<Network>().is_some_and(|network| {
                let desktop = &network.0.read(cx).desktop;
                desktop.connected && desktop.projects.iter().any(|project| project.rights.agent)
            })
        },
        start: |events, cx| {
            let (commands, received) = mpsc::unbounded();
            let link = VoiceLink {
                conversation: Uuid::new_v4(),
                commands: received,
                events,
                resampler: ListeningResampler::new(VOICE_INPUT_SAMPLE_RATE)?,
                unsent: None,
                is_waiting: false,
                has_ended: false,
            };
            Controller::global(cx).update(cx, |state, _| {
                ensure!(state.desktop.connected, "The laptop is not connected.");
                if let Some(previous) = state.desktop.voice.replace(link) {
                    previous.fail("Another voice chat started.");
                }
                Ok(())
            })?;
            Ok(Arc::new(LaptopEngine(commands)))
        },
    });
}

struct LaptopEngine(mpsc::UnboundedSender<VoiceCommand>);

impl VoiceEngine for LaptopEngine {
    fn send(&self, command: VoiceCommand) -> Result<()> {
        self.0
            .unbounded_send(command)
            .ok()
            .context("The connection to the laptop ended.")
    }
}

/// The desktop's side of the conversation.
pub(crate) struct VoiceLink {
    conversation: Uuid,
    commands: mpsc::UnboundedReceiver<VoiceCommand>,
    events: VoiceEventSender,
    resampler: ListeningResampler,
    unsent: Option<VoiceInput>,
    is_waiting: bool,
    has_ended: bool,
}

impl VoiceLink {
    pub fn fail(&self, message: impl Into<String>) {
        self.report(VoiceEvent::Failed(message.into()));
    }

    fn report(&self, event: VoiceEvent) {
        if self.events.unbounded_send(event).is_err() {
            log::debug!("voice: the conversation ended before the laptop answered");
        }
    }

    /// Asks the laptop for the next step. Returns false when the conversation is over.
    pub fn step(&mut self, connection: &Client) -> bool {
        if self.is_waiting {
            return true;
        }
        let input = match self.unsent.take() {
            Some(input) => input,
            None if self.has_ended => return false,
            None => self.next_input(),
        };
        if connection.send(Request::Voice(input.clone())).is_err() {
            self.unsent = Some(input);
        } else {
            self.is_waiting = true;
        }
        true
    }

    fn next_input(&mut self) -> VoiceInput {
        let mut steps = Vec::new();
        let mut audio = Vec::new();
        while audio.len() < MAX_AUDIO_PER_REQUEST {
            match self.commands.try_recv() {
                Ok(VoiceCommand::Audio(samples)) => {
                    audio.extend(self.resampler.resample(&samples));
                }
                Ok(VoiceCommand::PrepareVoice) => steps.push(VoiceStep::PrepareVoice),
                Ok(VoiceCommand::StartAnswer(answer)) => steps.push(VoiceStep::StartAnswer(answer)),
                Ok(VoiceCommand::Say {
                    answer,
                    text,
                    language,
                    voice,
                }) => steps.push(VoiceStep::Say {
                    answer,
                    text,
                    language: language.code().into(),
                    voice: voice as u8,
                }),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Closed) => {
                    self.has_ended = true;
                    break;
                }
            }
        }
        if !audio.is_empty() {
            steps.push(VoiceStep::Audio(encode(&audio)));
        }
        VoiceInput {
            conversation: self.conversation,
            steps,
            ended: self.has_ended,
        }
    }

    pub fn received(&mut self, conversation: Uuid, response: Response) {
        if conversation != self.conversation {
            return;
        }
        self.is_waiting = false;
        match response {
            Response::Voice(outputs) => {
                for output in outputs {
                    self.report(match output {
                        VoiceOutput::Ready => VoiceEvent::Ready,
                        VoiceOutput::SpeechStarted => VoiceEvent::SpeechStarted,
                        VoiceOutput::Preview(text) => VoiceEvent::Preview(text),
                        VoiceOutput::TurnEnded(text) => VoiceEvent::TurnEnded(text),
                        VoiceOutput::Speech {
                            answer,
                            audio,
                            sample_rate,
                        } => match decode(&audio) {
                            Ok(samples) => VoiceEvent::Speech {
                                answer,
                                samples,
                                sample_rate,
                            },
                            Err(error) => VoiceEvent::Failed(format!("{error:#}")),
                        },
                        VoiceOutput::Failed(message) => VoiceEvent::Failed(message),
                    });
                }
            }
            Response::Error(problem) => self.fail(problem.message()),
            _ => self.fail("The laptop gave an unexpected answer."),
        }
    }
}

/// The laptop's side of the conversation.
pub(crate) struct HostedVoice {
    session: Uuid,
    conversation: Uuid,
    engine: Box<dyn VoiceEngine>,
    events: mpsc::UnboundedReceiver<VoiceEvent>,
    waiting: VecDeque<VoiceEvent>,
    last_request: Instant,
}

impl HostedVoice {
    /// The desktop went away without ending the conversation.
    pub fn is_abandoned(&self) -> bool {
        self.last_request.elapsed() >= ABANDONED_AFTER
    }

    pub fn handle(
        current: &mut Option<Self>,
        session: Uuid,
        input: VoiceInput,
        start: impl FnOnce(VoiceEventSender) -> Result<Box<dyn VoiceEngine>>,
    ) -> Response {
        Self::try_handle(current, session, input, start).unwrap_or_else(|error| {
            Response::Voice(vec![VoiceOutput::Failed(format!("{error:#}"))])
        })
    }

    fn try_handle(
        current: &mut Option<Self>,
        session: Uuid,
        input: VoiceInput,
        start: impl FnOnce(VoiceEventSender) -> Result<Box<dyn VoiceEngine>>,
    ) -> Result<Response> {
        let is_current = current.as_ref().is_some_and(|voice| {
            voice.session == session && voice.conversation == input.conversation
        });
        if input.ended {
            if is_current {
                *current = None;
            }
            return Ok(Response::Voice(Vec::new()));
        }
        if !is_current {
            ensure!(
                current
                    .as_ref()
                    .is_none_or(|voice| voice.session == session),
                "Another device is talking to the laptop."
            );
            // The old models leave memory before the new ones load.
            *current = None;
            let (sender, events) = mpsc::unbounded();
            *current = Some(Self {
                session,
                conversation: input.conversation,
                engine: start(sender)?,
                events,
                waiting: VecDeque::new(),
                last_request: Instant::now(),
            });
        }
        let voice = current.as_mut().context("The voice chat ended.")?;
        voice.last_request = Instant::now();
        for step in input.steps {
            voice.engine.send(command(step)?)?;
        }
        Ok(Response::Voice(voice.take_outputs()))
    }

    fn take_outputs(&mut self) -> Vec<VoiceOutput> {
        while let Ok(event) = self.events.try_recv() {
            self.waiting.push_back(event);
        }
        let mut outputs = Vec::new();
        let mut speech_bytes = 0;
        while speech_bytes < MAX_SPEECH_PER_RESPONSE
            && let Some(event) = self.waiting.pop_front()
        {
            outputs.push(match event {
                VoiceEvent::Ready => VoiceOutput::Ready,
                VoiceEvent::SpeechStarted => VoiceOutput::SpeechStarted,
                VoiceEvent::Preview(text) => VoiceOutput::Preview(text),
                VoiceEvent::TurnEnded(text) => VoiceOutput::TurnEnded(text),
                VoiceEvent::Speech {
                    answer,
                    samples,
                    sample_rate,
                } => {
                    let audio = encode(&samples);
                    speech_bytes += audio.len();
                    VoiceOutput::Speech {
                        answer,
                        audio,
                        sample_rate,
                    }
                }
                VoiceEvent::Failed(message) => VoiceOutput::Failed(message),
            });
        }
        outputs
    }
}

fn command(step: VoiceStep) -> Result<VoiceCommand> {
    Ok(match step {
        VoiceStep::Audio(audio) => VoiceCommand::Audio(decode(&audio)?),
        VoiceStep::PrepareVoice => VoiceCommand::PrepareVoice,
        VoiceStep::StartAnswer(answer) => VoiceCommand::StartAnswer(answer),
        VoiceStep::Say {
            answer,
            text,
            language,
            voice,
        } => VoiceCommand::Say {
            answer,
            text,
            language: Language::from_code(&language).context("Unknown language")?,
            voice: SpokenVoice::VARIANTS
                .get(usize::from(voice))
                .copied()
                .unwrap_or_default(),
        },
    })
}

fn encode(samples: &[f32]) -> String {
    let bytes = samples
        .iter()
        .flat_map(|sample| ((sample.clamp(-1., 1.) * f32::from(i16::MAX)) as i16).to_le_bytes())
        .collect::<Vec<_>>();
    BASE64_STANDARD.encode(bytes)
}

fn decode(audio: &str) -> Result<Vec<f32>> {
    let bytes = BASE64_STANDARD.decode(audio).context("Unreadable audio")?;
    let (samples, rest) = bytes.as_chunks::<2>();
    ensure!(rest.is_empty(), "Unreadable audio");
    Ok(samples
        .iter()
        .map(|sample| f32::from(i16::from_le_bytes(*sample)) / f32::from(i16::MAX))
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_survives_the_trip() -> Result<()> {
        let samples = [0., 0.5, -0.5, 1., -1.];
        for (sent, received) in samples.iter().zip(decode(&encode(&samples))?) {
            assert!((sent - received).abs() < 0.001, "{sent} became {received}");
        }
        assert!(decode("AA==").is_err());
        Ok(())
    }

    #[test]
    fn one_device_talks_at_a_time() {
        struct Silent;
        impl VoiceEngine for Silent {
            fn send(&self, _: VoiceCommand) -> Result<()> {
                Ok(())
            }
        }
        let mut current = None;
        let mut ask = |session, conversation, ended| {
            let input = VoiceInput {
                conversation,
                steps: Vec::new(),
                ended,
            };
            match HostedVoice::handle(&mut current, session, input, |events| {
                events.unbounded_send(VoiceEvent::Ready)?;
                Ok(Box::new(Silent))
            }) {
                Response::Voice(outputs) => outputs,
                _ => panic!("expected a voice response"),
            }
        };
        let [first, second, talk, other] = [(); 4].map(|_| Uuid::new_v4());
        assert_eq!(ask(first, talk, false), [VoiceOutput::Ready]);
        assert_eq!(ask(first, talk, false), []);
        assert!(matches!(
            ask(second, other, false).as_slice(),
            [VoiceOutput::Failed(_)]
        ));
        assert_eq!(ask(second, other, true), []);
        assert_eq!(ask(first, talk, true), []);
        assert_eq!(ask(second, other, false), [VoiceOutput::Ready]);
    }
}
