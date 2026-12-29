use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// One step of a spoken conversation. The desktop keeps asking, because the
/// laptop can only answer requests.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VoiceInput {
    pub conversation: Uuid,
    pub steps: Vec<VoiceStep>,
    /// Frees the speech models on the laptop.
    pub ended: bool,
}

/// Audio is Base64 of mono 16-bit little-endian samples.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum VoiceStep {
    Audio(String),
    PrepareVoice,
    Say {
        answer: u64,
        text: String,
        language: String,
        voice: u8,
    },
    StartAnswer(u64),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum VoiceOutput {
    Ready,
    SpeechStarted,
    Preview(String),
    TurnEnded(String),
    Speech {
        answer: u64,
        audio: String,
        sample_rate: u32,
    },
    Failed(String),
}
