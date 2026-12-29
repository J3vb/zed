use serde::{Deserialize, Serialize};
use uuid::Uuid;

mod registry;
pub use registry::{Admission, Device, Gate, Pending, Registry, Session};

mod journal;
pub use journal::{Event, Journal, LogEntry, LogFilter, LogPage};

mod voice;
pub use voice::{VoiceInput, VoiceOutput, VoiceStep};

mod service;
pub use service::{Client, ClientEvent, Reply, Server, Work};

#[cfg(test)]
mod tests;

pub fn timestamp() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct SharedProject {
    pub id: String,
    pub name: String,
    pub rights: Rights,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Rights {
    pub agent: bool,
    pub edit: bool,
    pub terminal: bool,
    pub notes: bool,
}

impl Rights {
    pub fn contains(self, requested: Self) -> bool {
        (!requested.agent || self.agent)
            && (!requested.edit || self.edit)
            && (!requested.terminal || self.terminal)
            && (!requested.notes || self.notes)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub id: Uuid,
    pub project: String,
    pub action: Action,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Action {
    Prompt {
        thread: Option<String>,
        text: String,
    },
    Decision {
        thread: String,
        question: String,
        option: String,
    },
    Edit {
        path: String,
        version: String,
        text: String,
    },
    Terminal {
        command: String,
    },
    CreateNote {
        title: String,
        text: String,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Phase {
    Queued,
    Running,
    Waiting,
    Complete,
    Failed,
    Interrupted,
    Unknown,
    Expired,
}

impl Phase {
    pub fn active(self) -> bool {
        matches!(self, Self::Queued | Self::Running | Self::Waiting)
    }
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub id: String,
    pub title: String,
    pub options: Vec<(String, String)>,
}

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Progress {
    pub phase: Phase,
    pub thread: Option<String>,
    pub text: String,
    pub question: Option<Question>,
}

impl Progress {
    pub fn new(phase: Phase, text: impl Into<String>) -> Self {
        Self {
            phase,
            thread: None,
            text: text.into(),
            question: None,
        }
    }
}

/// What the agent said since the last message to it, without tools and thoughts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Answer {
    pub turn: usize,
    pub text: String,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Update {
    pub sequence: u64,
    pub id: Uuid,
    pub progress: Progress,
}

pub const MAX_VISIBLE_ENTRIES: usize = 100;

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Query {
    Files {
        search: String,
    },
    Document {
        path: String,
        known_version: Option<Uuid>,
    },
    Notes {
        search: String,
    },
    Note {
        id: String,
    },
    Threads,
    Thread {
        id: String,
        known_version: Option<Uuid>,
    },
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Request {
    Projects,
    Read { project: String, query: Query },
    Submit(Command),
    Status { project: String, id: Uuid },
    Changes { project: String, after: u64 },
    Voice(VoiceInput),
}

#[derive(Clone, Serialize, Deserialize)]
pub enum Response {
    Connected {
        hostname: String,
        projects: Vec<SharedProject>,
    },
    Projects(Vec<SharedProject>),
    Entries(Vec<(String, String)>),
    Document {
        path: String,
        version: String,
        text: String,
    },
    NotModified,
    Thread {
        revision: Uuid,
        progress: Progress,
        answer: Answer,
    },
    Status(Option<Update>),
    Changes {
        reset: bool,
        updates: Vec<Update>,
    },
    Voice(Vec<VoiceOutput>),
    Error(Problem),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Problem {
    Denied,
    Invalid,
    IdConflict,
    Unavailable,
    Storage,
    TooLarge,
}

impl std::fmt::Display for Problem {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(self.message())
    }
}

impl std::error::Error for Problem {}

impl Problem {
    pub fn message(self) -> &'static str {
        match self {
            Self::Denied => {
                "Access denied. Check the session and project permissions on the laptop."
            }
            Self::Invalid => {
                "The request is no longer valid. Refresh the project before trying again."
            }
            Self::IdConflict => {
                "Command ID already in use. Check the original command on the laptop."
            }
            Self::Unavailable => "The resource is unavailable. Check the laptop and reconnect.",
            Self::Storage => {
                "The laptop could not save the command. Check storage before continuing."
            }
            Self::TooLarge => "This item is too large to transfer. Open it on the laptop.",
        }
    }
}
