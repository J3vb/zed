use serde::{Deserialize, Serialize};
use uuid::Uuid;

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum Operation {
    Start {
        text: String,
    },
    NewTask {
        text: String,
        kind: TaskKind,
    },
    FollowUp {
        task: Uuid,
        text: String,
    },
    Answer {
        task: Uuid,
        question: Uuid,
        choice: Choice,
    },
    Reviewed {
        task: Uuid,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum TaskKind {
    Research,
    Code,
    Test,
    Review,
    HeavyWork,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Choice {
    AllowOnce,
    Deny,
    Text(String),
    Retry,
    AlreadyDone(String),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum View {
    Summary,
    Chat {
        task: Option<Uuid>,
        before: Option<u64>,
        #[serde(default)]
        pages: Archive,
    },
    Usage {
        from: u64,
        until: u64,
    },
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Overview {
    pub questions: u32,
    pub working: u32,
    pub waiting: u32,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
pub enum Section {
    NeedsInput,
    ReadyForReview,
    Working,
    Waiting,
    Done,
}

pub const TASK_PAGE_SIZE: u32 = 32;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Archive {
    pub failed: u32,
    pub review: u32,
    pub done: u32,
}

impl Archive {
    pub fn count(self, section: Section) -> u32 {
        match section {
            Section::NeedsInput => self.failed,
            Section::ReadyForReview => self.review,
            Section::Done => self.done,
            Section::Working | Section::Waiting => 0,
        }
    }

    pub fn set(&mut self, section: Section, value: u32) {
        match section {
            Section::NeedsInput => self.failed = value,
            Section::ReadyForReview => self.review = value,
            Section::Done => self.done = value,
            Section::Working | Section::Waiting => {}
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct TaskRow {
    pub id: Uuid,
    pub title: String,
    pub model: String,
    pub detail: String,
    pub section: Section,
    pub branch: Option<String>,
    pub directory: Option<String>,
    pub when_busy: Option<String>,
    pub local_only: bool,
    pub failed: bool,
    pub next_model: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum MessageType {
    User,
    Step,
    Answer,
    Result,
    Error,
    Question,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ChatLine {
    pub sequence: u64,
    pub task: Uuid,
    pub title: String,
    pub kind: MessageType,
    pub text: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PromptKind {
    Permission,
    Input,
    Unavailable,
    Unknown,
    OnLaptop,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prompt {
    pub task: Uuid,
    pub id: Uuid,
    pub kind: PromptKind,
    #[serde(default)]
    pub can_always_allow: bool,
    pub text: String,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limit {
    pub percent: Option<f64>,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub five_hours: Limit,
    pub weekly: Limit,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plans {
    pub claude: Plan,
    pub chatgpt: Plan,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub lines: Vec<ChatLine>,
    pub older: bool,
    pub tasks: Vec<TaskRow>,
    pub archived: Archive,
    pub pages: Archive,
    pub prompts: Vec<Prompt>,
    pub slots: u16,
    pub occupied: u32,
    pub waiting: u32,
    pub coordinator: String,
    pub plans: Plans,
}

#[derive(Clone, Copy, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Totals {
    pub tasks: u64,
    pub calls: u64,
    pub missing: u64,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Metering {
    pub plans: Plans,
    pub local: Totals,
    pub completed: u64,
    pub by_model: Vec<(String, Totals)>,
    pub estimates: Vec<(String, Option<u128>)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Report {
    Summary(Overview),
    Chat(Board),
    Usage(Metering),
}
