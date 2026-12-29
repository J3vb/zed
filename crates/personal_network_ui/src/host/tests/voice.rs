use super::*;
use futures::{StreamExt as _, channel::mpsc};
use voice_chat::{Language, RemoteVoice, VoiceCommand, VoiceEngine, VoiceEvent, VoiceEventSender};

/// Understands every piece of audio as its length and speaks silence.
pub(super) struct EchoingVoice(pub VoiceEventSender);

impl VoiceEngine for EchoingVoice {
    fn send(&self, command: VoiceCommand) -> Result<()> {
        self.0.unbounded_send(match command {
            VoiceCommand::Audio(samples) => VoiceEvent::TurnEnded(samples.len().to_string()),
            VoiceCommand::PrepareVoice => VoiceEvent::Ready,
            VoiceCommand::Say { answer, .. } => VoiceEvent::Speech {
                answer,
                samples: vec![0.; 441],
                sample_rate: 44_100,
            },
            VoiceCommand::StartAnswer(answer) => VoiceEvent::Preview(answer.to_string()),
        })?;
        Ok(())
    }
}

fn start(cx: &mut TestAppContext) -> (Arc<dyn VoiceEngine>, mpsc::UnboundedReceiver<VoiceEvent>) {
    let (sender, events) = mpsc::unbounded();
    let engine = cx.update(|cx| {
        let remote = *cx.global::<RemoteVoice>();
        assert!((remote.is_connected)(cx));
        (remote.start)(sender, cx).expect("start talking")
    });
    (engine, events)
}

#[gpui::test]
async fn the_desktop_talks_with_the_laptops_speech_models(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    cx.update(|cx| {
        let remote = *cx.global::<RemoteVoice>();
        assert!(!(remote.is_connected)(cx));
    });
    fixture.connect(cx);
    let (engine, mut events) = start(cx);
    for command in [
        VoiceCommand::PrepareVoice,
        VoiceCommand::StartAnswer(3),
        VoiceCommand::Say {
            answer: 3,
            text: "Klaar.".into(),
            language: Language::Dutch,
            voice: Default::default(),
        },
        VoiceCommand::Audio(vec![0.; 48_000]),
    ] {
        engine.send(command).expect("send");
    }
    let mut received = Vec::new();
    fixture.until(cx, |_, _| {
        while let Ok(event) = events.try_recv() {
            received.push(event);
        }
        received.len() == 4
    });
    assert_eq!(received[0], VoiceEvent::Ready);
    assert_eq!(received[1], VoiceEvent::Preview("3".into()));
    assert!(matches!(
        &received[2],
        VoiceEvent::Speech { answer: 3, samples, sample_rate: 44_100 } if samples.len() == 441
    ));
    let VoiceEvent::TurnEnded(length) = &received[3] else {
        panic!("expected the turn to end: {:?}", received[3]);
    };
    let length: usize = length.parse().expect("length");
    assert!((15_900..=16_000).contains(&length), "{length} samples");

    drop(engine);
    fixture.until(cx, |host, desktop| {
        host.voice.is_none() && desktop.voice.is_none()
    });
}

#[gpui::test]
async fn losing_the_laptop_ends_the_conversation(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    let (_engine, mut events) = start(cx);
    fixture.until(cx, |host, _| host.voice.is_some());
    fixture.status.set(SessionStatus {
        unlocked: false,
        invalidated: true,
        resumed: false,
    });
    fixture.until(cx, |_, desktop| !desktop.connected);
    assert!(matches!(events.next().await, Some(VoiceEvent::Failed(_))));
}
