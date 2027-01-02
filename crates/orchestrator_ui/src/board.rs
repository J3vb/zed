//! What one PC tells the other about its tasks, and what it can ask for.

use std::collections::{BTreeMap, BTreeSet};

use orchestrator::{
    Chat, Model, NewTask, Queue, Report, Slots, Task, TaskId, WaitingFor, Worktree,
};
use pc_link::PcKind;
use pc_sync::ProjectFolder;
use serde::{Deserialize, Serialize};

use crate::{
    chat::{Answer, Question},
    manager::rename_keys,
};

/// Older ones stay on the PC where they ran.
pub(crate) const MAX_DONE: usize = 50;

/// How much is left of a subscription, in percent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlanLimit {
    pub left: Option<f64>,
    pub resets_at: Option<i64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub five_hours: PlanLimit,
    pub weekly: PlanLimit,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Plans {
    pub claude: Option<Plan>,
    pub chatgpt: Option<Plan>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Row {
    pub task: Task,
    pub waiting_for: Option<WaitingFor>,
    pub question: Option<Question>,
}

/// Approved work that is only on the PC where the task ran.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToPush {
    pub branch: String,
    pub changes: usize,
}

/// Everything about the tasks on one PC.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Board {
    pub rows: Vec<Row>,
    /// Done tasks that are too old for `rows`, for each project.
    pub older: BTreeMap<String, usize>,
    /// How projects were called before they got a Git address, and how now.
    #[serde(default)]
    pub names: BTreeMap<String, String>,
    pub coordinators: BTreeMap<String, Chat>,
    /// Chats that were the coordinator before the person started a fresh one.
    #[serde(default)]
    pub old_coordinators: BTreeSet<String>,
    pub slots: Slots,
    /// Slots that the tasks of this PC use.
    pub used_slots: u32,
    pub to_push: BTreeMap<String, ToPush>,
    pub local_model: Option<Model>,
    pub models: Vec<Model>,
    pub plans: Plans,
    pub plans_at: Option<i64>,
}

impl Board {
    /// The other PC can still use old names.
    pub(crate) fn use_new_names(&mut self, queue: &Queue) {
        for row in &mut self.rows {
            row.task.project = queue.name_of(&row.task.project).to_string();
        }
        rename_keys(&mut self.older, queue, |known, more| *known += more);
        rename_keys(&mut self.coordinators, queue, |_, _| {});
        rename_keys(&mut self.to_push, queue, |known, more| {
            known.changes += more.changes;
        });
    }
}

/// Something that the person can do with a task.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Act {
    Stop,
    Continue,
    /// With the question that the person saw.
    Answer(Answer, Question),
    RunAgain(bool),
    UseModel(Model),
    AskForChanges(String),
    /// From the coordinator, for a task that does not work now.
    Message(String),
    Approve,
    FixConflicts,
    Discard,
    /// The check fails, but the person wants to see the changes.
    ReviewAnyway,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Ask {
    /// Answered with the [`Board`] of the other PC.
    News(Box<Board>),
    Act {
        task: TaskId,
        act: Act,
        by: PcKind,
    },
    Add {
        id: TaskId,
        task: Box<NewTask>,
        folder: ProjectFolder,
    },
    /// A task that goes on here, because the other PC closes Zed.
    Take {
        task: Box<Task>,
        folder: ProjectFolder,
        coordinator: Option<Chat>,
    },
    /// Results for the coordinator on the PC that asked for the tasks.
    Report(Box<Report>),
    Push {
        project: String,
    },
    /// The person does not want to push this now.
    DoNotPush {
        project: String,
    },
    /// Answered with the changes of a task as text.
    Changes(TaskId),
    /// Answered with a [`orchestrator::UsageReport`].
    Usage {
        from: i64,
        to: i64,
    },
}

/// What is still here of a task that moved to the other PC.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct LeftBehind {
    pub project: String,
    pub worktree: Worktree,
    pub chat: Option<Chat>,
}

/// A task that waits until the other PC is there.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Unsent {
    pub row: Row,
    pub new: NewTask,
    pub folder: ProjectFolder,
}
