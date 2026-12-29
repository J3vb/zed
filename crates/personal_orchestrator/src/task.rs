use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Action, Checkout, Model, Routing};

pub(crate) const MAX_STEPS: u32 = 64;
pub(crate) const MAX_TASKS: usize = 12;
pub(crate) const MAX_TEXT: usize = 8192;

pub(crate) fn check_text(text: &str, limit: usize) -> Result<()> {
    ensure!(
        !text.trim().is_empty() && text.len() <= limit && !text.contains('\0'),
        "Text is missing, invalid or too long"
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Coordinator,
    Research,
    Code,
    Test,
    Review,
    HeavyWork,
}

impl Kind {
    pub fn needs_worktree(self) -> bool {
        matches!(self, Self::Code | Self::Test | Self::HeavyWork)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Agreement,
    Decision,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "name", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tool {
    ListFiles {
        search: String,
    },
    ReadFile {
        path: String,
    },
    WriteFile {
        path: String,
        content: String,
    },
    DeleteFile {
        path: String,
    },
    RunCommand {
        command: String,
    },
    #[serde(rename = "push_to_github")]
    PushToGitHub,
    Merge {
        pull_request: u32,
    },
    Remember {
        category: Category,
        text: String,
    },
}

impl Tool {
    pub fn action(&self) -> Action {
        match self {
            Self::ListFiles { .. } | Self::ReadFile { .. } => Action::ReadFile,
            Self::WriteFile { .. } => Action::WriteFile,
            Self::DeleteFile { .. } => Action::DeleteFile,
            Self::RunCommand { .. } => Action::RunCommand,
            Self::PushToGitHub => Action::PushToGitHub,
            Self::Merge { .. } => Action::Merge,
            Self::Remember { .. } => Action::Remember,
        }
    }

    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::PushToGitHub => {}
            Self::Merge { pull_request } => {
                ensure!(*pull_request > 0, "Invalid pull request number")
            }
            Self::RunCommand { command } => check_text(command, 4096)?,
            Self::ListFiles { search } => ensure!(
                search.len() <= 256 && !search.contains(char::is_control),
                "Choose a short file name or folder to search for"
            ),
            Self::Remember { text, .. } => {
                check_text(text, 2000)?;
                ensure!(
                    text.chars().count() <= second_brain::agent_writes::MAX_FACT_CHARS
                        && !text.contains(char::is_control),
                    "Save a single short agreement or decision"
                );
                ensure!(
                    second_brain::scan_text(text, Default::default()).is_empty(),
                    "Remove possible secrets from the note"
                );
            }
            Self::ReadFile { path } | Self::DeleteFile { path } | Self::WriteFile { path, .. } => {
                check_text(path, 1024)?;
                ensure!(
                    !path.contains([':', '\\'])
                        && !path.contains(char::is_control)
                        && path.split('/').all(|part| !part.is_empty()
                            && !part.starts_with('.')
                            && !part.ends_with([' ', '.'])),
                    "Use a relative project path"
                );
                ensure!(second_brain::scan_filename(path).is_empty(), "Private file");
                if let Self::WriteFile { content, .. } = self {
                    ensure!(
                        content.len() <= MAX_TEXT && !content.contains('\0'),
                        "Invalid file content"
                    );
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assignment {
    pub kind: Kind,
    pub title: String,
    pub prompt: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Reply {
    Split { tasks: Vec<Assignment> },
    Ask { text: String },
    Tool { tool: Tool },
    Complete { text: String },
    Error { text: String },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Step {
    Checkout,
    Model,
    Tool(Tool),
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Question {
    Permission { model: Option<Model> },
    Input { text: String },
    Unavailable { reason: String },
    Unknown { attempt: Uuid, model: Option<Model> },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum State {
    Queued,
    Running { attempt: Uuid, model: Option<Model> },
    Waiting { id: Uuid, question: Question },
    Joining,
    Complete,
    Failed,
}

impl State {
    pub fn finished(&self) -> bool {
        matches!(self, Self::Complete | Self::Failed)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Answer {
    AllowOnce,
    Decline,
    Text(String),
    AlreadyDone(String),
    Retry,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Task {
    pub id: Uuid,
    pub chat: Uuid,
    pub project: String,
    pub root: Uuid,
    pub parent: Option<Uuid>,
    pub kind: Kind,
    pub title: String,
    pub prompt: String,
    pub routing: Routing,
    pub local_only: bool,
    pub checkout: Option<Checkout>,
    pub(crate) base: Option<String>,
    pub state: State,
    pub step: Step,
    pub completed_steps: u32,
    pub last_model: Option<Model>,
    pub needs_review: bool,
    #[serde(default)]
    pub(crate) follow_up: bool,
    pub(crate) delegated: bool,
    pub(crate) approval: Option<Approval>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub(crate) struct Approval {
    pub step: u32,
    pub model: Option<Model>,
}

impl Task {
    pub(crate) fn new(project: String, id: Uuid, chat: Uuid, assignment: Assignment) -> Self {
        Self {
            id,
            chat,
            root: id,
            project,
            parent: None,
            kind: assignment.kind,
            title: assignment.title,
            prompt: assignment.prompt,
            routing: Routing::default(),
            local_only: false,
            checkout: None,
            base: None,
            state: State::Queued,
            step: if assignment.kind.needs_worktree() {
                Step::Checkout
            } else {
                Step::Model
            },
            completed_steps: 0,
            last_model: None,
            needs_review: false,
            follow_up: false,
            delegated: false,
            approval: None,
        }
    }

    pub fn can_delegate(&self) -> bool {
        !self.follow_up
            && !self.delegated
            && (self.parent.is_none() || self.parent == Some(self.root))
    }

    pub(crate) fn validate_reply(&self, reply: &Reply) -> Result<()> {
        match reply {
            Reply::Split { tasks } => {
                ensure!(self.can_delegate(), "Delegation limit reached");
                ensure!((1..=MAX_TASKS).contains(&tasks.len()), "Invalid plan size");
                for task in tasks {
                    ensure!(
                        task.kind != Kind::Coordinator,
                        "A plan cannot create a coordinator"
                    );
                    check_text(&task.title, 160)?;
                    check_text(&task.prompt, MAX_TEXT)?;
                }
            }
            Reply::Tool { tool } => tool.validate()?,
            Reply::Ask { text } | Reply::Complete { text } | Reply::Error { text } => {
                check_text(text, MAX_TEXT)?;
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum MessageKind {
    Request,
    Step,
    Question,
    Answer,
    Result,
    Error,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub sequence: u64,
    pub task: Uuid,
    pub kind: MessageKind,
    pub text: String,
}
