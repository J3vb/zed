//! The list of tasks and what they did. Both PCs have the same one: each task and
//! each run is taken from the PC that changed it last.

use std::collections::HashMap;

use chrono::{DateTime, NaiveTime, TimeDelta, Utc};
use pc_link::PcKind;
use pc_sync::ProjectFolder;
use serde::{Deserialize, Serialize};

use crate::{
    git_changes::SeenCommits,
    schedule::{Repeat, WhenOff},
};

/// Of each task, so that a busy one does not push out the runs of another.
const MAX_RUNS: usize = 30;
/// A PC that was off for longer than this could bring a deleted task back.
const REMEMBER_DELETED: TimeDelta = TimeDelta::days(180);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TaskProject {
    pub name: String,
    pub folders: Vec<ProjectFolder>,
}

impl TaskProject {
    pub fn is_same(&self, other: &Self) -> bool {
        pc_sync::is_same_project(&self.folders, &other.folders)
    }

    pub(crate) fn key(&self) -> String {
        let keys: Vec<&str> = self
            .folders
            .iter()
            .map(|folder| folder.key.as_str())
            .collect();
        keys.join("\n")
    }
}

/// What the agent can do besides reading files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct May {
    pub change_files: bool,
    pub run_commands: bool,
    pub use_internet: bool,
}

impl May {
    /// Then it works in its own copy, and a copy is of one project.
    pub fn needs_own_copy(&self) -> bool {
        self.change_files || self.run_commands
    }
}

/// What a run did to the files, for the person to review.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Changes {
    pub files: usize,
    pub tests: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Task {
    pub id: String,
    pub name: String,
    pub prompt: String,
    pub projects: Vec<TaskProject>,
    pub repeat: Repeat,
    pub time: NaiveTime,
    pub runs_on: PcKind,
    /// `provider/model`
    pub model: String,
    pub model_name: String,
    pub when_off: WhenOff,
    pub get_commits: bool,
    #[serde(default)]
    pub may: May,
    /// Times before this one do not count, such as from before the task was made.
    pub counts_from: DateTime<Utc>,
    pub changed_at: DateTime<Utc>,
    pub is_deleted: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum RunState {
    Working,
    /// The agent asks for something.
    NeedsInput,
    Done,
    /// It changed files, and nobody approved or discarded them yet.
    Review(Changes),
    Stopped,
    Failed(String),
    /// Zed was closed while it was working.
    Interrupted,
}

impl RunState {
    pub fn is_active(&self) -> bool {
        matches!(self, Self::Working | Self::NeedsInput)
    }
}

/// Work that a run could not see, because it is only on the other PC.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotIncluded {
    pub project: String,
    pub files: usize,
    pub pc: PcKind,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Run {
    pub id: String,
    pub task_id: String,
    pub pc: PcKind,
    /// The time in the schedule that this run is for. Nothing for "Run now".
    pub due_at: Option<DateTime<Utc>>,
    pub is_late: bool,
    pub covers_from: DateTime<Utc>,
    pub started_at: DateTime<Utc>,
    pub state: RunState,
    pub session: Option<String>,
    pub not_included: Vec<NotIncluded>,
    /// Only kept for the last run of a task that worked.
    #[serde(default)]
    pub seen: SeenCommits,
    pub changed_at: DateTime<Utc>,
}

/// The projects of all tasks with files that are not in Git, by [`TaskProject::key`].
pub(crate) type FilesNotInGit = HashMap<String, usize>;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Store {
    pub tasks: HashMap<String, Task>,
    pub runs: HashMap<String, Run>,
}

impl Store {
    /// Whether anything changed.
    pub fn merge(&mut self, other: Store) -> bool {
        let mut is_changed = false;
        for (id, task) in other.tasks {
            if self
                .tasks
                .get(&id)
                .is_none_or(|known| known.changed_at < task.changed_at)
            {
                self.tasks.insert(id, task);
                is_changed = true;
            }
        }
        for (id, run) in other.runs {
            if self
                .runs
                .get(&id)
                .is_none_or(|known| known.changed_at < run.changed_at)
            {
                self.runs.insert(id, run);
                is_changed = true;
            }
        }
        is_changed
    }

    pub fn clean_up(&mut self, now: DateTime<Utc>) {
        self.tasks
            .retain(|_, task| !task.is_deleted || now - task.changed_at < REMEMBER_DELETED);
        let mut by_task: HashMap<&str, Vec<&Run>> = HashMap::new();
        for run in self.runs.values() {
            by_task.entry(&run.task_id).or_default().push(run);
        }
        let mut old: Vec<String> = Vec::new();
        for (task_id, mut runs) in by_task {
            let is_there = self.tasks.get(task_id).is_some_and(|task| !task.is_deleted);
            runs.sort_by_key(|run| std::cmp::Reverse(run.started_at));
            let keep = if is_there { MAX_RUNS } else { 0 };
            old.extend(runs.iter().skip(keep).map(|run| run.id.clone()));
        }
        for id in old {
            self.runs.remove(&id);
        }
    }

    pub fn save_task(&mut self, mut task: Task, now: DateTime<Utc>) {
        task.changed_at = self.stamp(self.tasks.get(&task.id).map(|task| task.changed_at), now);
        self.tasks.insert(task.id.clone(), task);
    }

    pub fn save_run(&mut self, mut run: Run, now: DateTime<Utc>) {
        run.changed_at = self.stamp(self.runs.get(&run.id).map(|run| run.changed_at), now);
        self.runs.insert(run.id.clone(), run);
    }

    /// Always later than the last change, because the clocks of the PCs differ.
    fn stamp(&self, before: Option<DateTime<Utc>>, now: DateTime<Utc>) -> DateTime<Utc> {
        before.map_or(now, |before| now.max(before + TimeDelta::milliseconds(1)))
    }

    /// The newest first.
    pub fn runs_of(&self, task_id: &str) -> Vec<&Run> {
        let mut runs: Vec<&Run> = self
            .runs
            .values()
            .filter(|run| run.task_id == task_id)
            .collect();
        runs.sort_by_key(|run| std::cmp::Reverse(run.started_at));
        runs
    }

    pub fn listed_tasks(&self) -> Vec<&Task> {
        let mut tasks: Vec<&Task> = self
            .tasks
            .values()
            .filter(|task| !task.is_deleted)
            .collect();
        tasks.sort_by_key(|task| (task.name.to_lowercase(), task.id.clone()));
        tasks
    }
}
