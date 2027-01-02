use agent_settings::May;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{check::Check, test_run::TestRun, worktree::ChangedFile};

pub type TaskId = Uuid;

/// What a task is about, which decides the model when nobody chose one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Research,
    Code,
    Test,
    Review,
    HeavyWork,
}

impl Kind {
    pub const ALL: [Self; 5] = [
        Self::Research,
        Self::Code,
        Self::Test,
        Self::Review,
        Self::HeavyWork,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Research => "Research",
            Self::Code => "Write code",
            Self::Test => "Tests",
            Self::Review => "Code review",
            Self::HeavyWork => "Heavy work",
        }
    }
}

/// An agent, with the model it has to use when the agent lets Zed choose.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Model {
    pub agent: String,
    /// As `provider/model`.
    pub model: Option<String>,
    pub name: String,
}

const LOCAL_PROVIDERS: [&str; 3] = ["llama.cpp", "lmstudio", "ollama"];

impl Model {
    /// Runs on an own PC, so it costs nothing and needs a slot.
    pub fn is_local(&self) -> bool {
        self.model
            .as_deref()
            .and_then(|model| model.split_once('/'))
            .is_some_and(|(provider, _)| LOCAL_PROVIDERS.contains(&provider))
    }

    pub(crate) fn is_same(&self, other: &Self) -> bool {
        self.agent == other.agent && self.model == other.model
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WhenBusy {
    #[default]
    Wait,
    Use(Model),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Chat {
    pub agent: String,
    pub session: String,
}

/// The own copy of the project in which a task works.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
    /// The branch that gets the changes after Approve.
    pub into: String,
    /// Files that Zed copied here and that never go into Git.
    #[serde(default)]
    pub copied: Vec<String>,
}

/// Why a task can not go on without the person.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Problem {
    /// The agent wants to do something. The text says what.
    Permission(String),
    Question(String),
    /// A model that is not local, which nobody allowed for this task yet.
    UseModel(Model),
    /// The agent that is not signed in on this PC.
    SignIn(String),
    Stopped {
        by: String,
        at: i64,
    },
    /// Zed closed while this command ran, so nobody knows if it finished.
    Interrupted {
        command: String,
    },
    Failed(String),
    /// The agent did not get the check of the project to pass.
    CheckFailed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Ending {
    Approved,
    Discarded,
    /// There was nothing to approve.
    NoChanges,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Waiting,
    Working {
        since: i64,
        doing: Option<String>,
        /// The command that runs now.
        command: Option<String>,
    },
    NeedsInput(Problem),
    Review {
        /// Files that were changed on both sides since the task started.
        conflicts: Vec<String>,
    },
    Done(Ending),
}

/// The five groups in which the person sees the tasks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Group {
    NeedsInput,
    Review,
    Working,
    Waiting,
    Done,
}

impl State {
    pub fn group(&self) -> Group {
        match self {
            Self::NeedsInput(_) => Group::NeedsInput,
            Self::Review { .. } => Group::Review,
            Self::Working { .. } => Group::Working,
            Self::Waiting => Group::Waiting,
            Self::Done(_) => Group::Done,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewTask {
    pub project: String,
    pub title: String,
    pub prompt: String,
    pub kind: Kind,
    /// `None` lets the settings of the PC decide.
    pub model: Option<Model>,
    pub start_after: Option<TaskId>,
    /// The person chose the model of this task, so a cloud model is fine.
    pub model_allowed: bool,
    /// Tasks that the coordinator gave out together.
    pub request: Option<Uuid>,
    /// For work that nobody watches: the agent can only do this, and never asks.
    #[serde(default)]
    pub may: Option<May>,
    /// What the agent also gets with the prompt.
    #[serde(default)]
    pub context: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: TaskId,
    pub project: String,
    pub title: String,
    pub prompt: String,
    pub kind: Kind,
    pub model: Option<Model>,
    /// The model other than a local one that the person allowed.
    pub allowed_model: Option<Model>,
    pub start_after: Option<TaskId>,
    pub request: Option<Uuid>,
    #[serde(default)]
    pub may: Option<May>,
    #[serde(default)]
    pub context: Option<String>,
    pub state: State,
    pub created: i64,
    pub changed: i64,
    /// Counts the times that the task started, to recognise news that is too late.
    pub run: u32,
    /// What the chat gets when the task starts again.
    pub next_message: Option<String>,
    /// Bring in the target branch first, so the task can solve the conflicts.
    pub update_first: bool,
    pub chat: Option<Chat>,
    pub worktree: Option<Worktree>,
    /// The first command of the project did not run in the worktree yet.
    #[serde(default)]
    pub needs_setup: bool,
    pub files: Vec<ChangedFile>,
    pub summary: Option<String>,
    pub tests: Option<TestRun>,
    #[serde(default)]
    pub check: Option<Check>,
    /// The coordinator knows how this ended.
    pub reported: bool,
}

impl Task {
    pub fn new(id: TaskId, new: NewTask, now: i64) -> Result<Self> {
        ensure!(
            !new.prompt.trim().is_empty(),
            "Say what should be done first"
        );
        let title = match new.title.trim() {
            "" => first_words(&new.prompt),
            title => title.to_string(),
        };
        Ok(Self {
            id,
            project: new.project,
            title,
            next_message: Some(new.prompt.clone()),
            prompt: new.prompt,
            kind: new.kind,
            allowed_model: new.model.clone().filter(|_| new.model_allowed),
            model: new.model,
            start_after: new.start_after,
            request: new.request,
            may: new.may,
            context: new.context,
            state: State::Waiting,
            created: now,
            changed: now,
            run: 0,
            update_first: false,
            chat: None,
            worktree: None,
            needs_setup: false,
            files: Vec::new(),
            summary: None,
            tests: None,
            check: None,
            reported: false,
        })
    }

    pub fn group(&self) -> Group {
        self.state.group()
    }

    pub fn is_working(&self) -> bool {
        matches!(self.state, State::Working { .. })
    }

    /// Also when it waits for an answer in the middle of its work.
    pub fn is_going(&self) -> bool {
        matches!(
            self.state,
            State::Working { .. }
                | State::NeedsInput(Problem::Permission(_) | Problem::Question(_))
        )
    }

    pub(crate) fn uses_slot(&self) -> bool {
        self.is_working() && self.model.as_ref().is_some_and(Model::is_local)
    }
}

fn first_words(prompt: &str) -> String {
    const LENGTH: usize = 48;
    let line = prompt.trim().lines().next().unwrap_or_default();
    if line.chars().count() <= LENGTH {
        return line.trim_end_matches('.').to_string();
    }
    let mut title = String::new();
    for word in line.split_whitespace() {
        if !title.is_empty() && title.chars().count() + word.chars().count() >= LENGTH {
            break;
        }
        if !title.is_empty() {
            title.push(' ');
        }
        title.push_str(word);
    }
    title.chars().take(LENGTH).collect()
}
