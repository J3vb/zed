use anyhow::{Result, bail, ensure};
use personal_network::{
    Action, Command, Phase, Progress, Question as NetworkQuestion, SharedProject,
};
use uuid::Uuid;

use crate::{Answer, Engine, Model, Question, State, Step, Task, Tool};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Group {
    NeedsInput,
    ReadyForReview,
    Working,
    Waiting,
    Done,
}

#[derive(Clone, Debug)]
pub struct TaskSummary {
    pub id: Uuid,
    pub chat: Uuid,
    pub title: String,
    pub model: Model,
    pub group: Group,
    pub detail: String,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Slots {
    pub limit: u16,
    pub occupied: u32,
    pub waiting: u32,
}

impl Engine {
    pub fn slots(&self) -> Result<Slots> {
        let occupied = self.store.running_local()?;
        let limit = self.settings.max_local_agents;
        let mut queued = 0u32;
        for id in self.store.by_phase("queued")? {
            let task = self.store.load(id)?;
            if self.projects.contains_key(&task.project)
                && task.step == Step::Model
                && self
                    .settings
                    .model(&task, &self.local, occupied)
                    .is_none_or(|model| model.is_local())
            {
                queued += 1;
            }
        }
        let waiting = queued.saturating_sub(u32::from(limit).saturating_sub(occupied));
        Ok(Slots {
            limit,
            occupied,
            waiting,
        })
    }

    pub fn tasks(&self, project: &str, root: Uuid) -> Result<Vec<TaskSummary>> {
        ensure!(
            self.task(project, root)?.parent.is_none(),
            "Expected a project command"
        );
        let ids = self.store.db.select_bound::<_, Uuid>(
            "SELECT id FROM tasks WHERE project=? AND root=? AND parent IS NOT NULL ORDER BY rowid",
        )?((project, root))?;
        let occupied = self.store.running_local()?;
        let mut summaries = Vec::new();
        for id in ids {
            let task = self.store.load(id)?;
            let (group, detail) = self.describe(&task, occupied)?;
            // Keep file contents and command bodies out of the task list.
            let detail = detail
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect();
            let model = match &task.state {
                State::Waiting {
                    question: Question::Permission { model: Some(model) },
                    ..
                } => Some(model.clone()),
                State::Queued if task.step == Step::Model => {
                    self.settings.model(&task, &self.local, occupied)
                }
                _ => task.last_model.clone(),
            }
            .or_else(|| self.settings.model(&task, &self.local, 0))
            .unwrap_or_else(|| self.local.clone());
            summaries.push(TaskSummary {
                id,
                chat: task.chat,
                title: task.title,
                group,
                model,
                detail,
            });
        }
        summaries.sort_by_key(|task| task.group);
        Ok(summaries)
    }

    pub fn mark_reviewed(&mut self, project: &str, id: Uuid) -> Result<()> {
        let mut task = self.task(project, id)?;
        ensure!(
            task.needs_review && task.state == State::Complete,
            "No review pending"
        );
        task.needs_review = false;
        self.store.save(&task)
    }

    pub(crate) fn describe(&self, task: &Task, occupied: u32) -> Result<(Group, String)> {
        Ok(match &task.state {
            State::Running { .. } => (
                Group::Working,
                match &task.step {
                    Step::Model => "Waiting for model output",
                    Step::Checkout => "Creating worktree",
                    Step::Tool(tool) => match tool {
                        Tool::ListFiles { .. } => "Finding project files",
                        Tool::ReadFile { .. } => "Reading files",
                        Tool::WriteFile { .. } => "Editing files",
                        Tool::DeleteFile { .. } => "Deleting a file",
                        Tool::RunCommand { .. } => "Running a command",
                        Tool::PushToGitHub => "Pushing to GitHub",
                        Tool::Merge { .. } => "Merging a pull request",
                        Tool::Remember { .. } => "Saving to Second Brain",
                    },
                }
                .to_owned(),
            ),
            State::Joining => (Group::Waiting, "Waiting for subtasks".to_owned()),
            State::Queued => (
                Group::Waiting,
                if task.step == Step::Model
                    && self.settings.model(task, &self.local, occupied).is_none()
                {
                    "Waiting for a local slot"
                } else {
                    "Queued"
                }
                .to_owned(),
            ),
            State::Waiting { question, .. } => (Group::NeedsInput, question.title(task)?),
            State::Failed => (Group::NeedsInput, self.store.last_text(task.id)?),
            State::Complete if task.needs_review => {
                (Group::ReadyForReview, "Review changes".to_owned())
            }
            State::Complete => (Group::Done, self.store.last_text(task.id)?),
        })
    }

    fn authorize_access(&self, access: &SharedProject) -> Result<()> {
        // The connection's current grant must also cover any project data used in prior turns.
        let project = self.project(&access.id)?;
        ensure!(
            access.rights.contains(project.share.rights),
            "Insufficient project rights"
        );
        Ok(())
    }

    pub fn submit_from_desktop(
        &mut self,
        access: &SharedProject,
        command: &Command,
    ) -> Result<Uuid> {
        self.authorize_access(access)?;
        let Action::Prompt { thread, text } = &command.action else {
            bail!("Expected a project prompt");
        };
        ensure!(command.project == access.id, "Wrong project");
        if let Some(thread) = thread {
            ensure!(
                Uuid::parse_str(thread)? == self.store.project_chat(&access.id)?,
                "Wrong project chat"
            );
        }
        self.enqueue(&access.id, command.id, text.clone(), true)
    }

    fn pending_child(&self, project: &str, root: Uuid, chat: Option<&str>) -> Result<Option<Task>> {
        let pending = self.store.db.select_bound::<_,Uuid>(
            "SELECT id FROM tasks WHERE project=? AND root=? AND phase='waiting' AND parent IS NOT NULL ORDER BY position"
        )?((project,root))?;
        for id in pending {
            let child = self.store.load(id)?;
            if chat.is_none_or(|chat| child.chat.to_string() == chat) {
                return Ok(Some(child));
            }
        }
        Ok(None)
    }

    /// The network host supplies the authenticated grant, never a project sent by the client.
    pub fn progress(&self, access: &SharedProject, id: Uuid) -> Result<Progress> {
        self.authorize_access(access)?;
        let mut task = self.task(&access.id, id)?;
        if task.parent.is_none()
            && task.state == State::Joining
            && let Some(child) = self.pending_child(&access.id, id, None)?
        {
            task = child;
        }
        let phase = match task.state {
            State::Waiting { .. } | State::Joining => Phase::Waiting,
            State::Running { .. } => Phase::Running,
            State::Queued => Phase::Queued,
            State::Complete => Phase::Complete,
            State::Failed => Phase::Failed,
        };
        let mut progress =
            Progress::new(phase, self.describe(&task, self.store.running_local()?)?.1);
        progress.thread = Some(task.chat.to_string());
        if let State::Waiting { id, question } = &task.state {
            let mut options = vec![("decline".to_owned(), "Deny".to_owned())];
            let (value, label) = match question {
                Question::Permission { .. } => ("allow_once", "Allow once"),
                Question::Input { .. } => ("answer", "Answer"),
                Question::Unavailable { .. } => ("retry", "Retry"),
                Question::Unknown { .. } => {
                    options.push(("retry".to_owned(), "Retry".to_owned()));
                    ("done", "Already done")
                }
            };
            options.push((value.to_owned(), label.to_owned()));
            progress.question = Some(NetworkQuestion {
                id: id.to_string(),
                title: progress.text.clone(),
                options,
            });
        }
        Ok(progress)
    }

    pub fn decide(&mut self, access: &SharedProject, id: Uuid, command: &Command) -> Result<()> {
        self.authorize_access(access)?;
        let mut task = self.task(&access.id, id)?;
        let Action::Decision {
            thread,
            question,
            option,
        } = &command.action
        else {
            bail!("Expected a decision");
        };
        if task.parent.is_none()
            && task.state == State::Joining
            && let Some(child) = self.pending_child(&access.id, id, Some(thread))?
        {
            task = child;
        }
        ensure!(
            command.project == access.id && thread == &task.chat.to_string(),
            "Wrong project or chat"
        );
        let answer = match option.as_str() {
            "allow_once" => Answer::AllowOnce,
            "decline" => Answer::Decline,
            "retry" => Answer::Retry,
            value if let Some(text) = value.strip_prefix("answer:") => {
                Answer::Text(text.to_owned())
            }
            value if let Some(text) = value.strip_prefix("done:") => {
                Answer::AlreadyDone(text.to_owned())
            }
            _ => bail!("Unknown or incomplete decision"),
        };
        self.answer(&access.id, task.id, Uuid::parse_str(question)?, answer)
    }
}
