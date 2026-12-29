mod commands;
mod desktop;
mod execution;
mod memory;
mod policy;
mod presentation;
mod project;
mod store;
mod task;
mod transitions;
mod usage;

use std::{collections::BTreeMap, path::Path};

use anyhow::{Context as _, Result, ensure};
use language_model::LanguageModelId;
use uuid::Uuid;

pub use commands::Active;
pub use desktop::{Group, Slots, TaskSummary};
pub use execution::{Completion, Job, Laptop, ToolCall, ToolExecutor, ToolResult};
pub use memory::Memory;
pub use policy::{Action, LOCAL_PROVIDER, Model, Permission, Routing, Settings, WhenBusy};
pub use project::{Checkout, Project, Revision};
use store::Store;
pub use task::{
    Answer, Assignment, Category, Kind, Message, MessageKind, Question, Reply, State, Step, Task,
    Tool,
};
use task::{Approval, MAX_STEPS, MAX_TEXT, check_text};
pub use usage::{ApiPrice, Counts, Usage};

pub struct Engine {
    store: Store,
    settings: Settings,
    local: Model,
    projects: BTreeMap<String, Project>,
}

impl Engine {
    /// Use one laptop profile directory, outside the repositories, across all projects.
    pub fn open(directory: &Path, managed_local_model: LanguageModelId) -> Result<Self> {
        let local = Model::local(managed_local_model);
        local.validate()?;
        let store = Store::open(directory)?;
        let settings = store.settings()?;
        let engine = Self {
            store,
            settings,
            local,
            projects: BTreeMap::new(),
        };
        engine.recover()?;
        Ok(engine)
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn configure(&mut self, settings: Settings) -> Result<()> {
        settings.validate()?;
        self.store.save_settings(&settings)?;
        self.settings = settings;
        Ok(())
    }

    pub fn attach(&mut self, project: Project) -> Result<()> {
        self.store.bind(&project)?;
        self.projects.insert(project.share.id.clone(), project);
        Ok(())
    }

    pub fn detach(&mut self, project: &str) {
        self.projects.remove(project);
    }

    pub fn suspend_all(&mut self) -> Result<()> {
        self.projects.clear();
        self.recover()
    }

    fn project(&self, id: &str) -> Result<&Project> {
        self.projects
            .get(id)
            .context("Project is not attached to the laptop")
    }

    pub fn submit(&mut self, project: &str, id: Uuid, prompt: String) -> Result<Uuid> {
        self.enqueue(project, id, prompt, false)
    }

    fn enqueue(&self, project: &str, id: Uuid, prompt: String, local_only: bool) -> Result<Uuid> {
        let source = self.project(project)?;
        check_text(&prompt, MAX_TEXT)?;
        ensure!(!id.is_nil(), "Missing command ID");
        if let Some(task) = self.store.get(id)? {
            ensure!(
                task.project == project
                    && task.parent.is_none()
                    && task.prompt == prompt
                    && task.local_only == local_only,
                "The command ID was already used"
            );
            return Ok(task.chat);
        }
        self.store.check_capacity(1)?;
        let chat = self.store.project_chat(project)?;
        let mut task = Task::new(
            project.to_owned(),
            id,
            chat,
            Assignment {
                kind: Kind::Coordinator,
                title: "Coordinator".to_owned(),
                prompt,
            },
        );
        task.base = source.git.as_ref().map(|git| git.base.clone());
        task.local_only = local_only;
        if !local_only {
            task.routing.when_busy = self.settings.when_busy.clone();
        }
        self.store.db.with_savepoint("submit", || {
            self.store.save(&task)?;
            self.store
                .message(&task, MessageKind::Request, &task.prompt)
        })?;
        Ok(chat)
    }

    pub fn task(&self, project: &str, id: Uuid) -> Result<Task> {
        self.project(project)?;
        let task = self.store.load(id)?;
        ensure!(task.project == project, "Unknown task");
        Ok(task)
    }

    pub fn messages(&self, project: &str, task: Option<Uuid>, after: u64) -> Result<Vec<Message>> {
        self.project(project)?;
        self.store.messages(project, task, after)
    }

    pub fn route(&mut self, project: &str, id: Uuid, routing: Routing) -> Result<()> {
        routing.validate()?;
        let mut task = self.task(project, id)?;
        ensure!(task.state != State::Failed, "This task has stopped");
        ensure!(
            !task.local_only
                || (routing.when_busy == WhenBusy::Wait
                    && routing
                        .model
                        .as_ref()
                        .is_none_or(|model| model == &self.local)),
            "Desktop requests use the managed local model"
        );
        if matches!(
            task.state,
            State::Waiting {
                question: Question::Permission { model: Some(_) },
                ..
            }
        ) {
            task.state = State::Queued;
        }
        if task.step == Step::Model {
            task.approval = None;
        }
        task.routing = routing;
        self.store.save(&task)
    }

    /// The caller can execute several claimed jobs concurrently. Reservation and intent
    /// must commit together before any model, Git operation or tool sees the request.
    pub fn claim(&mut self) -> Result<Option<Job>> {
        let occupied = self.store.running_local()?;
        for id in self.store.by_phase("queued")? {
            let mut task = self.store.load(id)?;
            ensure!(task.state == State::Queued, "Invalid queue entry");
            let Some(project) = self.projects.get(&task.project) else {
                continue;
            };
            if task.completed_steps >= MAX_STEPS {
                self.fail(&mut task, "Step limit reached")?;
                continue;
            }
            if let Err(error) = project.authorize(&task) {
                self.fail(&mut task, &error.to_string())?;
                continue;
            }
            let model = if task.step == Step::Model {
                let Some(model) = self.settings.model(&task, &self.local, occupied) else {
                    continue;
                };
                Some(model)
            } else {
                None
            };
            let ask_for_notes = project.memory.as_ref().is_some_and(Memory::ask_first);
            let approved = task.approval
                == Some(Approval {
                    step: task.completed_steps,
                    model: model.clone(),
                });
            let permission = self
                .settings
                .check(&task.step, model.as_ref(), ask_for_notes);
            let laptop_confirmation = task.needs_laptop_confirmation();
            match permission {
                Permission::Deny => {
                    self.fail(&mut task, "Action denied by laptop settings")?;
                    continue;
                }
                _ if !approved && (permission == Permission::Confirm || laptop_confirmation) => {
                    self.ask(&mut task, Question::Permission { model })?;
                    continue;
                }
                _ => {}
            }
            let history = if model.is_some() {
                self.store.history(&task)?
            } else {
                Vec::new()
            };
            let attempt = Uuid::new_v4();
            if let Some(model) = &model {
                task.last_model = Some(model.clone());
            }
            task.state = State::Running { attempt, model };
            task.approval = None;
            self.store.save(&task)?;
            return Ok(Some(Job {
                task,
                project: project.clone(),
                attempt,
                history,
                approved,
            }));
        }
        Ok(None)
    }
}

#[cfg(test)]
mod tests;
