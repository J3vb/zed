use anyhow::{Result, bail, ensure};
use uuid::Uuid;

use crate::{
    Answer, Assignment, Completion, Engine, MessageKind, Question, Reply, State, Step, Task, Tool,
    execution::Outcome,
    task::{Approval, MAX_TEXT, check_text},
};

impl Engine {
    pub(crate) fn recover(&self) -> Result<()> {
        for id in self.store.by_phase("running")? {
            let mut task = self.store.load(id)?;
            let State::Running { attempt, model } = task.state.clone() else {
                bail!("Corrupt running task");
            };
            self.store.db.with_savepoint("recover", || {
                if let Some(selected) = &model {
                    // The provider may have processed this request before the crash.
                    self.store
                        .record_usage(&task, attempt, selected, None, &Outcome::Unknown)?;
                }
                self.ask(&mut task, Question::Unknown { attempt, model })
            })?;
        }
        Ok(())
    }

    pub(crate) fn ask(&self, task: &mut Task, question: Question) -> Result<()> {
        let prompt = question.title(task)?;
        self.store.db.with_savepoint("question", || {
            task.state = State::Waiting {
                id: Uuid::new_v4(),
                question,
            };
            task.approval = None;
            self.store.save(task)?;
            self.store.message(task, MessageKind::Question, &prompt)
        })
    }

    pub fn answer(&self, project: &str, id: Uuid, question_id: Uuid, answer: Answer) -> Result<()> {
        let mut task = self.task(project, id)?;
        let State::Waiting {
            id: pending,
            question,
        } = task.state.clone()
        else {
            bail!("No pending question");
        };
        ensure!(pending == question_id, "This question is no longer current");
        self.store.db.with_savepoint("answer", || {
            task.state = State::Queued;
            let response = match (question, answer) {
                (_, Answer::Decline) => {
                    self.store.message(&task, MessageKind::Answer, "Declined")?;
                    return self.finish_task(&mut task, false, "Stopped by user");
                }
                (Question::Permission { model }, Answer::AllowOnce) => {
                    task.approval = Some(Approval {
                        step: task.completed_steps,
                        model,
                    });
                    "Allowed once".to_owned()
                }
                (Question::Input { .. }, Answer::Text(text)) => {
                    check_text(&text, MAX_TEXT)?;
                    text
                }
                (Question::Unknown { .. } | Question::Unavailable { .. }, Answer::Retry) => {
                    "Retry requested".to_owned()
                }
                (Question::Unknown { attempt, .. }, Answer::AlreadyDone(result)) => {
                    check_text(&result, MAX_TEXT)?;
                    self.store
                        .message(&task, MessageKind::Answer, "Confirmed complete")?;
                    task.completed_steps += 1;
                    if task.step == Step::Model {
                        if task.parent.is_some() && !task.follow_up {
                            self.store.db.exec_bound(
                                "UPDATE usage SET completed=1 WHERE attempt=? AND task=?",
                            )?((attempt, task.id))?;
                        }
                        return self.finish_task(&mut task, true, &result);
                    }
                    return self.observe(&mut task, &result);
                }
                _ => bail!("That answer does not apply to this question"),
            };
            self.store.message(&task, MessageKind::Answer, &response)?;
            self.store.save(&task)
        })
    }

    pub fn finish(&mut self, completion: Completion) -> Result<()> {
        let mut task = self.store.load(completion.id)?;
        let State::Running { attempt, model } = task.state.clone() else {
            bail!("Task is no longer running");
        };
        ensure!(attempt == completion.attempt, "Stale completion");
        self.store.db.with_savepoint("finish", || {
            if let Some(selected) = &model
                && !matches!(completion.outcome, Outcome::NotStarted(_))
            {
                self.store.record_usage(
                    &task,
                    attempt,
                    selected,
                    completion.usage,
                    &completion.outcome,
                )?;
            }
            match completion.outcome {
                Outcome::Unknown => {
                    return self.ask(&mut task, Question::Unknown { attempt, model });
                }
                Outcome::NotStarted(reason) if task.step == Step::Model => {
                    return self.ask(&mut task, Question::Unavailable { reason });
                }
                Outcome::Failed(text) | Outcome::NotStarted(text) => {
                    return self.finish_task(&mut task, false, &text);
                }
                Outcome::Observed(text) => {
                    ensure!(task.step != Step::Model, "Unexpected tool result");
                    if check_text(&text, MAX_TEXT).is_err() {
                        return self.ask(&mut task, Question::Unknown { attempt, model });
                    }
                    task.completed_steps += 1;
                    self.observe(&mut task, &text)
                }
                Outcome::Model(reply) => {
                    ensure!(task.step == Step::Model, "Unexpected model result");
                    if let Err(error) = task.validate_reply(&reply) {
                        return self.finish_task(&mut task, false, &error.to_string());
                    }
                    task.completed_steps += 1;
                    self.apply(&mut task, reply)
                }
            }
        })
    }

    fn observe(&self, task: &mut Task, text: &str) -> Result<()> {
        if matches!(
            task.step,
            Step::Tool(Tool::WriteFile { .. } | Tool::DeleteFile { .. })
        ) {
            task.needs_review = true;
        }
        self.store.message(task, MessageKind::Step, text)?;
        task.step = Step::Model;
        task.state = State::Queued;
        self.store.save(task)
    }

    fn apply(&self, task: &mut Task, reply: Reply) -> Result<()> {
        match reply {
            Reply::Complete { text } => self.finish_task(task, true, &text),
            Reply::Error { text } => self.finish_task(task, false, &text),
            Reply::Ask { text } => self.ask(task, Question::Input { text }),
            Reply::Tool { tool } => {
                self.store
                    .message(task, MessageKind::Step, &serde_json::to_string(&tool)?)?;
                task.step = Step::Tool(tool);
                task.state = State::Queued;
                self.store.save(task)
            }
            Reply::Split { tasks } => self.split(task, tasks),
        }
    }

    pub(crate) fn split(&self, parent: &mut Task, assignments: Vec<Assignment>) -> Result<()> {
        if let Err(error) = self.store.check_capacity(u32::try_from(assignments.len())?) {
            return self.finish_task(parent, false, &error.to_string());
        }
        let project = self.project(&parent.project)?;
        parent.delegated = true;
        parent.state = State::Joining;
        self.store.save(parent)?;
        self.store
            .message(parent, MessageKind::Step, "Waiting for assigned tasks")?;
        for assignment in assignments {
            let id = Uuid::new_v4();
            let mut child = Task::new(parent.project.clone(), id, Uuid::new_v4(), assignment);
            child.parent = Some(parent.id);
            child.root = parent.root;
            child.base = parent.base.clone();
            child.local_only = parent.local_only;
            if !child.local_only {
                child.routing.when_busy = self.settings.when_busy.clone();
            }
            if child.kind.needs_worktree()
                && let (Some(git), Some(base)) = (&project.git, &child.base)
            {
                child.checkout = Some(git.checkout(id, base));
            }
            self.store.save(&child)?;
            self.store
                .message(&child, MessageKind::Request, &child.prompt)?;
        }
        Ok(())
    }

    pub(crate) fn fail(&self, task: &mut Task, message: &str) -> Result<()> {
        self.store
            .db
            .with_savepoint("fail", || self.finish_task(task, false, message))
    }

    fn finish_task(&self, task: &mut Task, success: bool, text: &str) -> Result<()> {
        task.state = if success {
            State::Complete
        } else {
            State::Failed
        };
        task.approval = None;
        self.store.save(task)?;
        let kind = if success {
            MessageKind::Result
        } else {
            MessageKind::Error
        };
        self.store.message(task, kind, text)?;
        if let Some(parent) = task.parent
            && !task.follow_up
        {
            self.join(parent)?;
        }
        Ok(())
    }

    fn join(&self, id: Uuid) -> Result<()> {
        let mut parent = self.store.load(id)?;
        ensure!(parent.state == State::Joining, "Unexpected parent status");
        let mut results = Vec::new();
        let mut failed = false;
        for id in self.store.children(id)? {
            let child = self.store.load(id)?;
            if !child.state.finished() {
                return Ok(());
            }
            failed |= child.state == State::Failed;
            let text = self.store.last_text(id)?;
            let limit = text.floor_char_boundary(text.len().min(480));
            results.push(format!(
                "{} ({:?}) {}",
                child.title,
                child.state,
                &text[..limit]
            ));
        }
        self.store
            .message(&parent, MessageKind::Step, &results.join("\n"))?;
        // Never let a summary turn a failed child into a successful parent.
        parent.state = if failed { State::Failed } else { State::Queued };
        self.store.save(&parent)?;
        if failed && let Some(grandparent) = parent.parent {
            self.join(grandparent)?;
        }
        Ok(())
    }
}

impl Question {
    pub(crate) fn title(&self, task: &Task) -> Result<String> {
        let model = match self {
            Self::Input { text } => return Ok(text.clone()),
            Self::Unavailable { reason } => {
                return Ok(format!(
                    "{} — No model request was sent. {reason}. Check the model on the laptop, then retry.",
                    task.title
                ));
            }
            Self::Permission { model } | Self::Unknown { model, .. } => model,
        };
        let details = match (&task.step, model) {
            (Step::Model, Some(model)) => format!("Send task context to {}", model.label()),
            (Step::Checkout, _) => "Create a branch and worktree".to_owned(),
            (Step::Tool(tool), _) => match tool {
                Tool::ListFiles { search } if search.is_empty() => "List project files".to_owned(),
                Tool::ListFiles { search } => format!("Find project files matching {search}"),
                Tool::ReadFile { path } => format!("Read {path}"),
                Tool::WriteFile { path, content } => format!("Edit {path}\n{content}"),
                Tool::DeleteFile { path } => format!("Delete {path}"),
                Tool::RunCommand { command } => {
                    format!("Run this command on the laptop\n{command}")
                }
                Tool::PushToGitHub => "Push this task branch to GitHub".to_owned(),
                Tool::Merge { pull_request } => format!("Merge pull request #{pull_request}"),
                Tool::Remember { category, text } => {
                    let kind = match category {
                        crate::Category::Agreement => "agreement",
                        crate::Category::Decision => "decision",
                    };
                    format!("Save this {kind} in Second Brain\n{text}")
                }
            },
            _ => bail!("Missing model"),
        };
        let title = &task.title;
        let details = if let Some(checkout) = &task.checkout {
            format!("{details}\nTask branch {}", checkout.branch)
        } else {
            details
        };
        Ok(if matches!(self, Self::Unknown { .. }) {
            format!("{title} — Outcome unknown. Check before retrying. {details}")
        } else {
            format!("{title} — Allow this action? {details}")
        })
    }
}
