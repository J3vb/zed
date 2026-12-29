use anyhow::{Result, ensure};
use personal_network::coordinator::{Choice, Operation, PromptKind, TaskKind};
use uuid::Uuid;

use crate::{
    Answer, Assignment, Engine, Kind, MessageKind, Model, Question, State, Step, Task, Tool,
    task::{MAX_TEXT, check_text},
};

impl From<TaskKind> for Kind {
    fn from(kind: TaskKind) -> Self {
        match kind {
            TaskKind::Research => Self::Research,
            TaskKind::Code => Self::Code,
            TaskKind::Test => Self::Test,
            TaskKind::Review => Self::Review,
            TaskKind::HeavyWork => Self::HeavyWork,
        }
    }
}

impl Task {
    pub(crate) fn needs_laptop_confirmation(&self) -> bool {
        self.local_only
            && matches!(
                self.step,
                Step::Tool(Tool::RunCommand { .. } | Tool::PushToGitHub | Tool::Merge { .. })
            )
    }

    pub(crate) fn prompt_kind(&self, question: &Question, remote: bool) -> PromptKind {
        // A desktop cannot turn a confirmation into a new permission, or approve
        // a shell command that the existing server requires the laptop to review.
        if remote
            && !matches!(question, Question::Input { .. })
            && (!self.local_only || self.needs_laptop_confirmation())
        {
            return PromptKind::OnLaptop;
        }
        match question {
            Question::Permission { .. } => PromptKind::Permission,
            Question::Input { .. } => PromptKind::Input,
            Question::Unavailable { .. } => PromptKind::Unavailable,
            Question::Unknown { .. } => PromptKind::Unknown,
        }
    }
}

impl Engine {
    pub fn set_local_model(&mut self, model: Model) -> Result<()> {
        model.validate()?;
        ensure!(model.is_local(), "Choose a managed local model");
        self.local = model;
        Ok(())
    }

    pub fn operate(
        &mut self,
        project: &str,
        command: Uuid,
        operation: Operation,
        remote: bool,
    ) -> Result<()> {
        self.project(project)?;
        ensure!(!command.is_nil(), "Missing command ID");
        match operation {
            Operation::Start { text } => {
                self.enqueue(project, command, text, remote)?;
            }
            Operation::NewTask { text, kind } => {
                ensure!(
                    self.store.get(command)?.is_none(),
                    "This task already exists"
                );
                let title = text.split_whitespace().collect::<Vec<_>>().join(" ");
                let assignment = Assignment {
                    title: title.chars().take(40).collect(),
                    kind: kind.into(),
                    prompt: text.clone(),
                };
                self.store.check_capacity(2)?;
                self.store.db.with_savepoint("new_task", || {
                    self.enqueue(project, command, text, remote)?;
                    let mut parent = self.task(project, command)?;
                    self.split(&mut parent, vec![assignment])
                })?;
            }
            Operation::FollowUp { task, text } => {
                check_text(&text, MAX_TEXT)?;
                let mut task = self.task(project, task)?;
                ensure!(
                    task.parent.is_some() && task.state == State::Complete,
                    "Wait for this task to finish first"
                );
                ensure!(
                    self.task(project, task.root)?.state.finished(),
                    "Wait for the project summary first"
                );
                ensure!(
                    !remote || task.local_only,
                    "Continue this task on the laptop"
                );
                self.store.check_capacity(1)?;
                task.step = Step::Model;
                task.state = State::Queued;
                task.follow_up = true;
                self.store.db.with_savepoint("follow_up", || {
                    self.store.message(&task, MessageKind::Answer, &text)?;
                    self.store.save(&task)
                })?;
            }
            Operation::Answer {
                task,
                question,
                choice,
            } => {
                let current = self.task(project, task)?;
                if let State::Waiting {
                    question: pending, ..
                } = &current.state
                {
                    ensure!(
                        current.prompt_kind(pending, remote) != PromptKind::OnLaptop,
                        "Answer this request on the laptop"
                    );
                }
                let answer = match choice {
                    Choice::Deny => Answer::Decline,
                    Choice::Text(text) => Answer::Text(text),
                    Choice::AllowOnce => Answer::AllowOnce,
                    Choice::Retry => Answer::Retry,
                    Choice::AlreadyDone(result) => Answer::AlreadyDone(result),
                };
                self.answer(project, task, question, answer)?;
            }
            Operation::Reviewed { task } => {
                ensure!(
                    !remote || self.task(project, task)?.local_only,
                    "Review this task on the laptop"
                );
                self.mark_reviewed(project, task)?;
            }
        }
        Ok(())
    }

    pub(crate) fn can_always_allow(&self, task: &Task) -> Result<bool> {
        if task.needs_laptop_confirmation() {
            return Ok(false);
        }
        let asks_for_notes = matches!(&task.step, Step::Tool(tool) if tool.action() == crate::Action::Remember)
            && self
                .project(&task.project)?
                .memory
                .as_ref()
                .is_some_and(crate::Memory::ask_first);
        Ok(!asks_for_notes)
    }

    pub fn allow_always(&mut self, project: &str, task: Uuid, question: Uuid) -> Result<()> {
        let current = self.task(project, task)?;
        ensure!(
            matches!(current.state, State::Waiting {
            id, question: Question::Permission { .. },
        } if id == question),
            "This permission request has expired"
        );
        ensure!(
            self.can_always_allow(&current)?,
            "This action requires a separate confirmation every time"
        );
        let action = match current.step {
            Step::Checkout => crate::Action::CreateWorktree,
            Step::Model => crate::Action::UseCloud,
            Step::Tool(tool) => tool.action(),
        };
        ensure!(
            self.settings.permission(action) != crate::Permission::Deny,
            "This action is blocked in Settings"
        );
        let mut settings = self.settings.clone();
        settings
            .permissions
            .insert(action, crate::Permission::Allow);
        self.store.db.with_savepoint("always", || {
            self.answer(project, task, question, Answer::AllowOnce)?;
            self.store.save_settings(&settings)
        })?;
        self.settings = settings;
        Ok(())
    }

    pub fn pending_projects(&self) -> Result<Vec<String>> {
        self.store.db.select::<String>(
            "SELECT DISTINCT project FROM tasks WHERE phase IN ('queued','running','joining','waiting') ORDER BY project",
        )?()
    }

    pub fn active_tasks(&self) -> Result<Vec<Active>> {
        let mut active = Vec::new();
        for phase in ["queued", "running", "waiting", "joining"] {
            for id in self.store.by_phase(phase)? {
                let task = self.store.load(id)?;
                if self.projects.contains_key(&task.project) {
                    active.push(Active {
                        id,
                        chat: task.chat,
                        project: task.project,
                        title: task.title,
                        status: match task.state {
                            State::Running { .. } => "Running",
                            State::Waiting { .. } => "Waiting for input",
                            State::Joining => "Waiting for tasks",
                            _ => "Queued",
                        },
                    });
                }
            }
        }
        Ok(active)
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Active {
    pub id: Uuid,
    pub chat: Uuid,
    pub project: String,
    pub title: String,
    pub status: &'static str,
}
