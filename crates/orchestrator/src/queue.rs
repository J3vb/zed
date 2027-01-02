use std::{collections::BTreeMap, path::Path};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    check::Check,
    settings::{Permission, Protected, Settings, Slots},
    store::Store,
    task::{Chat, Ending, Model, NewTask, Problem, State, Task, TaskId, WhenBusy, Worktree},
    test_run::TestRun,
    usage::{Period, Tokens, UsageReport},
    worktree::ChangedFile,
};

/// How projects were called before, and how they are called now.
const NAMES_NOTE: &str = "project_names";
const GO_ON: &str = "Go on with this task.";
const AFTER_CLOSE: &str =
    "Zed was closed while you worked on this task. Look at what is already done and go on.";

/// A task that has to start now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Claim {
    pub task: Task,
    pub model: Model,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WaitingFor {
    /// The title of the task that has to be done first.
    Task(String),
    Slot,
    /// The local model can not be reached.
    LocalModel,
}

/// Results that the coordinator has to hear about.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Report {
    pub project: String,
    pub tasks: Vec<Task>,
}

/// All tasks that run on this PC. Everything is written down before it counts.
pub struct Queue {
    store: Store,
    settings: Settings,
    tasks: BTreeMap<TaskId, Task>,
    coordinators: BTreeMap<String, Chat>,
    projects: BTreeMap<String, String>,
    names: BTreeMap<String, String>,
    local_model: Option<Model>,
    local_model_works: bool,
    used_elsewhere: u32,
}

impl Queue {
    pub fn open(folder: &Path, now: i64) -> Result<Self> {
        let store = Store::open(folder)?;
        let mut queue = Self {
            settings: store.settings()?,
            tasks: store
                .tasks()?
                .into_iter()
                .map(|task| (task.id, task))
                .collect(),
            coordinators: store.coordinators()?,
            projects: store.projects()?,
            names: match store.note(NAMES_NOTE)? {
                Some(names) => serde_json::from_str(&names).context("reading the project names")?,
                None => BTreeMap::new(),
            },
            store,
            local_model: None,
            local_model_works: false,
            used_elsewhere: 0,
        };
        queue.recover(now)?;
        Ok(queue)
    }

    /// Zed closed or crashed while these tasks worked.
    fn recover(&mut self, now: i64) -> Result<()> {
        for id in self.ids() {
            let task = self.task(id)?;
            let (state, message) = match &task.state {
                State::Working {
                    command: Some(command),
                    ..
                } => (
                    State::NeedsInput(Problem::Interrupted {
                        command: command.clone(),
                    }),
                    None,
                ),
                _ if task.is_going() => (State::Waiting, Some(after_close(task))),
                _ => continue,
            };
            self.change(id, now, |task| {
                task.state = state;
                task.next_message = message;
            })?;
        }
        Ok(())
    }

    /// A task as the other PC has to get it, to go on there.
    pub fn to_move(&self, id: TaskId) -> Result<Task> {
        let mut task = self.task(id)?.clone();
        if task.is_going() {
            task.next_message = Some(after_close(&task));
            task.state = State::Waiting;
        }
        ensure!(task.state == State::Waiting, "This task does not work now");
        Ok(task)
    }

    /// A task that comes from the other PC.
    pub fn take(&mut self, mut task: Task) -> Result<()> {
        task.project = self.name_of(&task.project).to_string();
        if !self.tasks.contains_key(&task.id) {
            self.store.save(&task)?;
            self.tasks.insert(task.id, task);
        }
        Ok(())
    }

    /// The task did not get to the other PC, so it goes on here.
    pub fn stay(&mut self, id: TaskId, now: i64) -> Result<()> {
        let message = after_close(self.task(id)?);
        self.change(id, now, |task| {
            if task.is_going() {
                task.next_message = Some(message);
                task.state = State::Waiting;
            }
        })
    }

    /// The other PC has this task now.
    pub fn forget(&mut self, id: TaskId) -> Result<()> {
        self.store.delete(id)?;
        self.tasks.remove(&id);
        Ok(())
    }

    fn ids(&self) -> Vec<TaskId> {
        self.tasks.keys().copied().collect()
    }

    pub fn task(&self, id: TaskId) -> Result<&Task> {
        self.tasks.get(&id).context("this task does not exist")
    }

    /// The oldest first.
    pub fn tasks(&self, project: Option<&str>) -> Vec<&Task> {
        let project = project.map(|project| self.name_of(project));
        let mut tasks: Vec<&Task> = self
            .tasks
            .values()
            .filter(|task| project.is_none_or(|project| task.project == project))
            .collect();
        tasks.sort_by_key(|task| (task.created, task.id));
        tasks
    }

    pub fn task_of_chat(&self, agent: &str, session: &str) -> Option<&Task> {
        self.tasks.values().find(|task| {
            task.chat
                .as_ref()
                .is_some_and(|chat| chat.agent == agent && chat.session == session)
        })
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub fn set_settings(&mut self, settings: Settings) -> Result<()> {
        settings.check()?;
        self.store.save_settings(&settings)?;
        self.settings = settings;
        Ok(())
    }

    pub fn coordinator(&self, project: &str) -> Option<&Chat> {
        self.coordinators.get(self.name_of(project))
    }

    pub fn coordinators(&self) -> impl Iterator<Item = (&String, &Chat)> {
        self.coordinators.iter()
    }

    pub fn set_coordinator(&mut self, project: &str, chat: Chat) -> Result<()> {
        let project = self.name_of(project).to_string();
        self.store.save_coordinator(&project, &chat)?;
        self.coordinators.insert(project, chat);
        Ok(())
    }

    /// How a project is called now. It gets another name when it gets a Git address.
    pub fn name_of<'a>(&'a self, project: &'a str) -> &'a str {
        self.names.get(project).map_or(project, String::as_str)
    }

    /// Every old name with the name that replaced it.
    pub fn names(&self) -> &BTreeMap<String, String> {
        &self.names
    }

    /// Gives everything of a project to its new name, with `coordinator` as the
    /// coordinator from now on. False when there is nothing to do.
    pub fn rename_project(
        &mut self,
        old: &str,
        new: &str,
        coordinator: Option<Chat>,
    ) -> Result<bool> {
        let new = self.name_of(new).to_string();
        // The first new name stays, or two PCs could keep changing it for each other.
        if old == new || self.names.contains_key(old) {
            return Ok(false);
        }
        let mut names = self.names.clone();
        for name in names.values_mut().filter(|name| *name == old) {
            *name = new.clone();
        }
        names.insert(old.to_string(), new.clone());
        let tasks: Vec<Task> = self
            .tasks
            .values()
            .filter(|task| task.project == old)
            .map(|task| Task {
                project: new.clone(),
                ..task.clone()
            })
            .collect();
        self.store.rename_project(
            old,
            &new,
            &tasks,
            coordinator.as_ref(),
            (NAMES_NOTE, &serde_json::to_string(&names)?),
        )?;
        self.tasks
            .extend(tasks.into_iter().map(|task| (task.id, task)));
        self.coordinators.remove(old);
        if let Some(coordinator) = coordinator {
            self.coordinators.insert(new.clone(), coordinator);
        }
        if let Some(folder) = self.projects.remove(old) {
            self.projects.entry(new).or_insert(folder);
        }
        self.names = names;
        Ok(true)
    }

    /// The folder of a project on this PC.
    pub fn folder(&self, project: &str) -> Option<&str> {
        self.projects.get(self.name_of(project)).map(String::as_str)
    }

    pub fn set_folder(&mut self, project: &str, folder: &str) -> Result<()> {
        if self.folder(project) != Some(folder) {
            let project = self.name_of(project).to_string();
            self.store.save_project(&project, folder)?;
            self.projects.insert(project, folder.into());
        }
        Ok(())
    }

    /// Something else to remember, under a name.
    pub fn note<T: serde::de::DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let note = self.store.note(name)?;
        Ok(note.map(|note| serde_json::from_str(&note)).transpose()?)
    }

    pub fn set_note<T: Serialize>(&self, name: &str, note: &T) -> Result<()> {
        self.store.save_note(name, &serde_json::to_string(note)?)
    }

    /// `works` is false while the PC with the model is off.
    pub fn set_local_model(&mut self, model: Option<Model>, works: bool) {
        self.local_model = model;
        self.local_model_works = works;
    }

    /// The tasks on the other PC that use the same local model.
    pub fn set_used_elsewhere(&mut self, slots: u32) {
        self.used_elsewhere = slots;
    }

    pub fn local_model(&self) -> Option<&Model> {
        self.local_model.as_ref()
    }

    /// Slots in use by the tasks of this PC.
    pub fn used_here(&self) -> u32 {
        self.used_slots()
    }

    pub fn slots(&self) -> Slots {
        Slots {
            used: self.used_slots() + self.used_elsewhere,
            total: self.settings.local_slots,
            waiting: self
                .tasks
                .values()
                .filter(|task| self.waiting_for(task) == Some(WaitingFor::Slot))
                .count() as u32,
        }
    }

    fn used_slots(&self) -> u32 {
        self.tasks.values().filter(|task| task.uses_slot()).count() as u32
    }

    fn change(&mut self, id: TaskId, now: i64, change: impl FnOnce(&mut Task)) -> Result<()> {
        let mut task = self.task(id)?.clone();
        change(&mut task);
        task.changed = now;
        self.store.save(&task)?;
        self.tasks.insert(id, task);
        Ok(())
    }

    pub fn add(&mut self, new: NewTask, now: i64) -> Result<TaskId> {
        self.add_as(Uuid::new_v4(), new, now)
    }

    /// Adding the same task twice gives one task.
    pub fn add_as(&mut self, id: TaskId, mut new: NewTask, now: i64) -> Result<TaskId> {
        if self.tasks.contains_key(&id) {
            return Ok(id);
        }
        new.project = self.name_of(&new.project).to_string();
        if let Some(first) = new.start_after {
            ensure!(
                self.task(first)?.project == new.project,
                "A task can only start after a task of the same project"
            );
        }
        let task = Task::new(id, new, now)?;
        self.store.save(&task)?;
        self.tasks.insert(id, task);
        Ok(id)
    }

    fn chosen_model(&self, task: &Task) -> Option<Model> {
        task.model
            .as_ref()
            .or_else(|| self.settings.models.get(&task.kind))
            .or(self.local_model.as_ref())
            .cloned()
    }

    /// `None` when the task can start, or is not waiting at all.
    pub fn waiting_for(&self, task: &Task) -> Option<WaitingFor> {
        if task.state != State::Waiting {
            return None;
        }
        if let Some(first) = task.start_after.and_then(|first| self.tasks.get(&first))
            && task.run == 0
            && !matches!(first.state, State::Done(_))
        {
            return Some(WaitingFor::Task(first.title.clone()));
        }
        match self.chosen_model(task) {
            Some(model) if !model.is_local() => None,
            Some(_) if self.local_model_works => (self.used_slots() + self.used_elsewhere
                >= self.settings.local_slots)
                .then_some(WaitingFor::Slot),
            _ => Some(WaitingFor::LocalModel),
        }
    }

    /// Picks the tasks that may start, and counts them as working from now on.
    pub fn start(&mut self, now: i64) -> Result<Vec<Claim>> {
        let mut waiting: Vec<(bool, i64, TaskId)> = self
            .tasks
            .values()
            .filter(|task| task.state == State::Waiting)
            .map(|task| (task.run == 0, task.created, task.id))
            .collect();
        // Work that already began goes before new work.
        waiting.sort();
        let mut claims = Vec::new();
        for (_, _, id) in waiting {
            claims.extend(self.start_one(id, now)?);
        }
        Ok(claims)
    }

    fn start_one(&mut self, id: TaskId, now: i64) -> Result<Option<Claim>> {
        let task = self.task(id)?;
        if task.run == 0
            && let Some(first) = task.start_after.and_then(|first| self.tasks.get(&first))
            && first.state == State::Done(Ending::Discarded)
        {
            let reason = format!("{} was discarded, and this task builds on it", first.title);
            self.change(id, now, |task| {
                // Continue starts it without the other task.
                task.start_after = None;
                task.state = State::NeedsInput(Problem::Failed(reason));
            })?;
            return Ok(None);
        }
        let model = match self.waiting_for(task) {
            None => self.chosen_model(task).context("no model for this task")?,
            Some(WaitingFor::Slot) => match &self.settings.when_busy {
                WhenBusy::Use(model) if task.model.is_none() => model.clone(),
                _ => return Ok(None),
            },
            Some(_) => return Ok(None),
        };
        let is_allowed = model.is_local()
            || task
                .allowed_model
                .as_ref()
                .is_some_and(|allowed| allowed.is_same(&model))
            || self.settings.permission(Protected::UseCloudModel) == Permission::Allow;
        if !is_allowed {
            let problem = match self.settings.permission(Protected::UseCloudModel) {
                Permission::Deny => Problem::Failed(format!(
                    "{} is not local, and the settings do not allow cloud models",
                    model.name
                )),
                _ => Problem::UseModel(model),
            };
            self.change(id, now, |task| task.state = State::NeedsInput(problem))?;
            return Ok(None);
        }
        let message = task
            .next_message
            .clone()
            .unwrap_or_else(|| GO_ON.to_string());
        self.change(id, now, |task| {
            task.state = State::Working {
                since: now,
                doing: None,
                command: None,
            };
            task.model = Some(model.clone());
            task.run += 1;
            task.reported = false;
        })?;
        Ok(Some(Claim {
            task: self.task(id)?.clone(),
            model,
            message,
        }))
    }

    fn is_current(&self, id: TaskId, run: u32) -> bool {
        self.tasks.get(&id).is_some_and(|task| {
            task.run == run
                && matches!(
                    task.state,
                    State::Working { .. }
                        | State::NeedsInput(Problem::Permission(_) | Problem::Question(_))
                )
        })
    }

    pub fn made_worktree(&mut self, id: TaskId, worktree: Worktree, now: i64) -> Result<()> {
        self.change(id, now, |task| {
            task.worktree = Some(worktree);
            task.needs_setup = true;
        })
    }

    /// The files are copied and the first command is done.
    pub fn set_up(&mut self, id: TaskId, copied: Vec<String>, now: i64) -> Result<()> {
        self.change(id, now, |task| {
            if let Some(worktree) = &mut task.worktree {
                worktree.copied = copied;
            }
            task.needs_setup = false;
        })
    }

    /// The agent goes on with what the check found. This is not new work, so the
    /// number of tries goes on too.
    pub fn fixes_check(&mut self, id: TaskId, run: u32, check: Check, now: i64) -> Result<()> {
        if !self.is_current(id, run) {
            return Ok(());
        }
        self.change(id, now, |task| {
            task.next_message = Some(check.message());
            task.check = Some(check);
        })
    }

    /// The person wrote while the check ran, so it has to run again later.
    pub fn forget_check(&mut self, id: TaskId, now: i64) -> Result<()> {
        self.change(id, now, |task| task.check = None)
    }

    /// Shows the changes, although the check fails.
    pub fn review_anyway(&mut self, id: TaskId, now: i64) -> Result<()> {
        let task = self.task(id)?;
        ensure!(
            task.state == State::NeedsInput(Problem::CheckFailed),
            "The check of this task did not fail"
        );
        ensure!(!task.files.is_empty(), "This task changed no files");
        self.change(id, now, |task| {
            task.state = State::Review {
                conflicts: Vec::new(),
            };
        })
    }

    /// The target branch is in the worktree now.
    pub fn updated_worktree(&mut self, id: TaskId, now: i64) -> Result<()> {
        self.change(id, now, |task| task.update_first = false)
    }

    /// The chat exists. From now on the task goes on in it.
    pub fn has_chat(&mut self, id: TaskId, chat: Chat, now: i64) -> Result<()> {
        self.change(id, now, |task| task.chat = Some(chat))
    }

    /// The chat got the message, so it is not sent again after a restart.
    pub fn message_sent(&mut self, id: TaskId, run: u32, now: i64) -> Result<()> {
        if !self.is_current(id, run) {
            return Ok(());
        }
        self.change(id, now, |task| task.next_message = None)
    }

    /// Also tells that an answer was given and the chat goes on.
    pub fn is_doing(
        &mut self,
        id: TaskId,
        run: u32,
        doing: Option<String>,
        command: Option<String>,
        now: i64,
    ) -> Result<()> {
        if !self.is_current(id, run) {
            return Ok(());
        }
        let task = self.task(id)?;
        let since = match &task.state {
            State::Working { since, .. } => *since,
            _ => now,
        };
        let state = State::Working {
            since,
            doing,
            command,
        };
        if task.state == state {
            return Ok(());
        }
        self.change(id, now, |task| task.state = state)
    }

    pub fn needs(&mut self, id: TaskId, run: u32, problem: Problem, now: i64) -> Result<()> {
        if !self.is_current(id, run) {
            return Ok(());
        }
        let state = State::NeedsInput(problem);
        if self.task(id)?.state == state {
            return Ok(());
        }
        self.change(id, now, |task| task.state = state)
    }

    pub fn finished(
        &mut self,
        id: TaskId,
        run: u32,
        files: Vec<ChangedFile>,
        summary: Option<String>,
        tests: Option<TestRun>,
        check: Option<Check>,
        now: i64,
    ) -> Result<()> {
        if !self.is_current(id, run) {
            return Ok(());
        }
        self.change(id, now, |task| {
            task.state = if files.is_empty() {
                State::Done(Ending::NoChanges)
            } else if check.as_ref().is_some_and(|check| !check.passed) {
                State::NeedsInput(Problem::CheckFailed)
            } else {
                State::Review {
                    conflicts: Vec::new(),
                }
            };
            task.files = files;
            task.summary = summary;
            task.tests = tests;
            task.check = check;
            task.next_message = None;
        })
    }

    /// The person wrote in the chat of a task that was not working.
    pub fn went_on(&mut self, id: TaskId, now: i64) -> Result<u32> {
        let task = self.task(id)?;
        if task.is_working() {
            return Ok(task.run);
        }
        self.change(id, now, |task| {
            task.state = State::Working {
                since: now,
                doing: None,
                command: None,
            };
            task.run += 1;
            task.next_message = None;
            task.check = None;
        })?;
        Ok(self.task(id)?.run)
    }

    /// The files that a stopped task already changed.
    pub fn set_files(&mut self, id: TaskId, files: Vec<ChangedFile>) -> Result<()> {
        let changed = self.task(id)?.changed;
        self.change(id, changed, |task| task.files = files)
    }

    pub fn stopped(
        &mut self,
        id: TaskId,
        by: String,
        files: Vec<ChangedFile>,
        now: i64,
    ) -> Result<()> {
        ensure!(
            matches!(
                self.task(id)?.state,
                State::Working { .. } | State::Waiting | State::NeedsInput(_)
            ),
            "This task already ended"
        );
        self.change(id, now, |task| {
            task.state = State::NeedsInput(Problem::Stopped { by, at: now });
            task.files = files;
            task.reported = true;
        })
    }

    /// Starts a task again that stopped, failed or has a question about a command.
    pub fn go_on(&mut self, id: TaskId, message: Option<String>, now: i64) -> Result<()> {
        ensure!(
            matches!(
                self.task(id)?.state,
                State::NeedsInput(
                    Problem::Stopped { .. }
                        | Problem::Failed(_)
                        | Problem::Interrupted { .. }
                        | Problem::SignIn(_)
                        | Problem::CheckFailed
                )
            ),
            "This task does not wait for you"
        );
        self.change(id, now, |task| {
            let failed = task.check.take().filter(|check| !check.passed);
            if task.state == State::NeedsInput(Problem::CheckFailed) && message.is_none() {
                task.next_message = failed.map(|check| check.message());
            }
            task.state = State::Waiting;
            if message.is_some() || task.next_message.is_none() {
                task.next_message = Some(message.unwrap_or_else(|| GO_ON.to_string()));
            }
        })
    }

    pub fn run_command_again(&mut self, id: TaskId, again: bool, now: i64) -> Result<()> {
        let State::NeedsInput(Problem::Interrupted { command }) = &self.task(id)?.state else {
            bail!("This question was already answered");
        };
        let message = if again {
            format!(
                "Zed was closed while this command ran, so it may not have finished: {command}\n\
                 Run it again and go on with the task."
            )
        } else {
            format!(
                "Zed was closed while this command ran, so it may not have finished: {command}\n\
                 Do not run it again. Go on with the rest of the task."
            )
        };
        self.go_on(id, Some(message), now)
    }

    /// The person chose this model, so it may be used for this task.
    pub fn use_model(&mut self, id: TaskId, model: Model, now: i64) -> Result<()> {
        ensure!(
            matches!(
                self.task(id)?.state,
                State::Waiting | State::NeedsInput(Problem::UseModel(_) | Problem::Failed(_))
            ),
            "This task already started"
        );
        self.change(id, now, |task| {
            task.allowed_model = Some(model.clone());
            task.model = Some(model);
            task.state = State::Waiting;
        })
    }

    pub fn ask_for_changes(&mut self, id: TaskId, message: String, now: i64) -> Result<()> {
        ensure!(
            matches!(self.task(id)?.state, State::Review { .. }),
            "This task is not ready for review"
        );
        ensure!(!message.trim().is_empty(), "Say what should change first");
        self.change(id, now, |task| {
            task.check = None;
            task.state = State::Waiting;
            task.next_message = Some(message);
        })
    }

    pub fn has_conflicts(&mut self, id: TaskId, files: Vec<String>, now: i64) -> Result<()> {
        self.change(id, now, |task| {
            task.state = State::Review { conflicts: files }
        })
    }

    pub fn fix_conflicts(&mut self, id: TaskId, now: i64) -> Result<()> {
        let task = self.task(id)?;
        let State::Review { conflicts } = &task.state else {
            bail!("This task is not ready for review");
        };
        ensure!(!conflicts.is_empty(), "These changes fit");
        let into = task
            .worktree
            .as_ref()
            .map_or("the main branch", |worktree| &worktree.into);
        let message = format!(
            "{into} changed after this task started. Zed merged {into} into your branch, and these \
             files have conflicts:\n{}\n\nSolve the conflicts so that both changes keep working, \
             remove all conflict markers and run the tests. Do not commit.",
            conflicts.join("\n")
        );
        self.change(id, now, |task| {
            task.state = State::Waiting;
            task.next_message = Some(message);
            task.update_first = true;
            task.check = None;
        })
    }

    pub fn ended(&mut self, id: TaskId, ending: Ending, now: i64) -> Result<()> {
        self.change(id, now, |task| {
            task.state = State::Done(ending);
            task.next_message = None;
            task.worktree = None;
        })
    }

    pub fn add_usage(&mut self, model: &Model, tokens: Tokens, now: i64) -> Result<()> {
        if tokens == Tokens::default() {
            return Ok(());
        }
        self.store.add_usage(model, &tokens, now)
    }

    pub fn usage(&self, period: Period) -> Result<UsageReport> {
        self.store.usage(period, self.tasks.values())
    }

    /// The results of requests in which nothing works any more. Each result comes
    /// here once.
    pub fn take_reports(&mut self, now: i64) -> Result<Vec<Report>> {
        let requests: std::collections::BTreeSet<Uuid> = self
            .tasks
            .values()
            .filter(|task| !task.reported && has_result(task))
            .filter_map(|task| task.request)
            .collect();
        let mut reports = Vec::new();
        for request in requests {
            let tasks: Vec<Task> = self
                .tasks(None)
                .into_iter()
                .filter(|task| task.request == Some(request))
                .cloned()
                .collect();
            let is_busy = tasks.iter().any(|task| {
                !has_result(task) && !matches!(self.waiting_for(task), Some(WaitingFor::Task(_)))
            });
            let Some(project) = tasks.first().map(|task| task.project.clone()) else {
                continue;
            };
            if is_busy {
                continue;
            }
            let news: Vec<Task> = tasks
                .into_iter()
                .filter(|task| !task.reported && has_result(task))
                .collect();
            for task in &news {
                let changed = task.changed;
                self.change(task.id, now, |task| task.reported = true)?;
                // Telling the coordinator is no change in the task.
                if let Some(task) = self.tasks.get_mut(&task.id) {
                    task.changed = changed;
                    self.store.save(task)?;
                }
            }
            reports.push(Report {
                project,
                tasks: news,
            });
        }
        Ok(reports)
    }
}

fn after_close(task: &Task) -> String {
    match (&task.next_message, &task.chat) {
        (Some(message), _) => message.clone(),
        (None, None) => task.prompt.clone(),
        (None, Some(_)) => AFTER_CLOSE.to_string(),
    }
}

fn has_result(task: &Task) -> bool {
    matches!(
        task.state,
        State::Review { .. }
            | State::Done(_)
            | State::NeedsInput(
                Problem::Failed(_)
                    | Problem::Stopped { .. }
                    | Problem::SignIn(_)
                    | Problem::CheckFailed
            )
    )
}
