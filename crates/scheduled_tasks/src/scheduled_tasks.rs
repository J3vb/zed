//! Tasks that an agent does at a set time, while Zed is open.
//!
//! Both PCs have the same list. Each task runs on one of them. What was missed
//! while that PC was off becomes one run when it is back.

mod chat_notes;
mod edit_task;
mod git_changes;
mod models;
mod page;
mod schedule;
mod store;
#[cfg(test)]
mod tests;
mod texts;

use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
    time::Duration,
};

use anyhow::{Context as _, Result};
use chrono::{DateTime, Local, TimeDelta, Utc};
use db::kvp::KeyValueStore;
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, Global, Subscription, Task as Job,
    TaskExt as _, WeakEntity,
};
use orchestrator::{Ending, Problem, State, TaskId};
use orchestrator_ui::{Orchestrator, Unattended};
use pc_link::{PcKind, PcLink, PcLinkEvent};
use pc_sync::PcSync;
use serde::{Deserialize, Serialize};
use task_chats::{ChatState, NewTaskChat, StateChanged, TaskChat, context_block};
use util::{ResultExt as _, path_list::PathList};

use crate::{
    git_changes::ProjectPlace,
    schedule::{Due, covers_from, due, next_time, runs_on},
    store::{Changes, FilesNotInGit, Store, needs_own_copy},
};

pub use crate::{
    chat_notes::{open_chat, thread_icon, thread_line},
    page::ScheduledTasksPage,
    schedule::{Repeat, WhenOff},
    store::{NotIncluded, Run, RunState, Task, TaskProject},
};

const STORE_KEY: &str = "scheduled_tasks";
const SHARE: &str = "scheduled-tasks/share";
const ASK: &str = "scheduled-tasks/ask";

const LOOK_AGAIN: Duration = Duration::from_secs(20);
/// The other PC may have done a missed run already, so first wait for its list.
const WAIT_FOR_OTHER_PC: TimeDelta = TimeDelta::seconds(60);
/// When the clock jumps by more than this, the PC was asleep.
const WAS_ASLEEP: TimeDelta = TimeDelta::minutes(2);
/// The other PC needs a moment to start a run and tell about it.
const BEFORE_MISSED: TimeDelta = TimeDelta::minutes(3);

const WAIT_FOR_MODEL: TimeDelta = TimeDelta::minutes(10);

type Clock = Rc<dyn Fn(&App) -> DateTime<Utc>>;

#[derive(Default, Serialize, Deserialize)]
struct Saved {
    store: Store,
    files_there: FilesNotInGit,
    waiting: HashMap<String, DateTime<Utc>>,
}

/// What one PC tells the other. Answered with the same from there.
#[derive(Serialize, Deserialize)]
struct Shared {
    store: Store,
    files_not_in_git: FilesNotInGit,
}

#[derive(Serialize, Deserialize)]
enum Ask {
    RunNow { task_id: String },
    Stop { run_id: String },
}

/// A run that was asked for and did not start yet.
#[derive(Clone)]
struct Wanted {
    task_id: String,
    /// The missed run that this one is in place of.
    due: Option<Due>,
    model: Option<String>,
}

struct Active {
    run_id: String,
    chat: Option<Entity<TaskChat>>,
    _changes: Option<Subscription>,
    _starting: Job<()>,
}

/// What does a run: a chat in the project, or a task of the Coordinator in its own
/// copy of it.
enum Doing {
    Chat(Entity<TaskChat>),
    Work(TaskId),
}

/// A run that did not happen because of something that is off.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Missed {
    pub task: Task,
    pub at: DateTime<Utc>,
    /// The PC that is off. This can be the other PC for its model only.
    pub pc_off: PcKind,
    /// Where the run can go on with another model.
    pub is_waiting: bool,
}

impl Missed {
    fn task_pc_is(&self, pc: PcKind) -> bool {
        self.pc_off != pc && self.task.runs_on == pc
    }
}

pub struct ScheduledTasks {
    link: Entity<PcLink>,
    store: Store,
    /// As the other PC told it the last time.
    files_there: FilesNotInGit,
    files_here: FilesNotInGit,
    /// Missed runs for which the person chose to wait.
    waiting: HashMap<String, DateTime<Utc>>,
    wanted: Vec<Wanted>,
    active: Vec<Active>,
    /// When a run was noticed first, to know if the PC was on at that time.
    noticed: HashMap<String, (Due, DateTime<Utc>)>,
    clock: Clock,
    /// From when this PC is on without a break.
    awake_since: DateTime<Utc>,
    last_look: DateTime<Utc>,
    /// The lists were compared since then.
    is_up_to_date: bool,
    sharing: Job<()>,
    looking_at_files: Job<()>,
    save_job: Job<()>,
    _looking: Job<()>,
    _subscriptions: Vec<Subscription>,
}

struct GlobalScheduledTasks(Entity<ScheduledTasks>);

impl Global for GlobalScheduledTasks {}

pub fn init(cx: &mut App) {
    let Some(link) = PcLink::global(cx) else {
        return;
    };
    let tasks = cx.new(|cx| ScheduledTasks::new(link, Rc::new(|_| Utc::now()), cx));
    cx.set_global(GlobalScheduledTasks(tasks));
    chat_notes::init(cx);
}

impl ScheduledTasks {
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalScheduledTasks>()
            .map(|tasks| tasks.0.clone())
    }

    fn new(link: Entity<PcLink>, clock: Clock, cx: &mut Context<Self>) -> Self {
        let saved: Saved = KeyValueStore::global(cx)
            .read_kvp(STORE_KEY)
            .log_err()
            .flatten()
            .and_then(|saved| serde_json::from_str(&saved).log_err())
            .unwrap_or_default();
        let now = clock(cx);
        let mut subscriptions = vec![cx.subscribe(&link, |this, _, event, cx| match event {
            PcLinkEvent::Connected => this.share(cx),
            PcLinkEvent::Disconnected => cx.notify(),
            PcLinkEvent::Asked | PcLinkEvent::RoleChanged => {}
        })];
        subscriptions.extend(
            PcSync::global(cx).map(|sync| cx.observe(&sync, |this, _, cx| this.look_at_files(cx))),
        );
        subscriptions.extend(
            Orchestrator::global(cx)
                .map(|orchestrator| cx.observe(&orchestrator, |this, _, cx| this.follow_work(cx))),
        );
        let mut this = Self {
            store: saved.store,
            files_there: saved.files_there,
            files_here: FilesNotInGit::new(),
            waiting: saved.waiting,
            wanted: Vec::new(),
            active: Vec::new(),
            noticed: HashMap::new(),
            clock,
            awake_since: now,
            last_look: now,
            is_up_to_date: false,
            sharing: Job::ready(()),
            looking_at_files: Job::ready(()),
            save_job: Job::ready(()),
            _looking: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOOK_AGAIN).await;
                    if this.update(cx, |this, cx| this.look(cx)).is_err() {
                        return;
                    }
                }
            }),
            _subscriptions: subscriptions,
            link,
        };
        this.note_interrupted_runs(cx);
        this.answer_the_other_pc(cx);
        this.look_at_files(cx);
        this.share(cx);
        this
    }

    fn now(&self, cx: &App) -> DateTime<Utc> {
        (self.clock)(cx)
    }

    /// The PC that is on the most.
    pub(crate) fn server_pc(&self, cx: &App) -> PcKind {
        let link = self.link.read(cx);
        link.server_pc().unwrap_or(link.this_pc())
    }

    pub(crate) fn this_pc(&self, cx: &App) -> PcKind {
        self.link.read(cx).this_pc()
    }

    pub(crate) fn has_other_pc(&self, cx: &App) -> bool {
        self.link.read(cx).paired_pc().is_some()
    }

    pub(crate) fn is_connected(&self, cx: &App) -> bool {
        self.link.read(cx).status().is_connected()
    }

    /// The PC that does this task.
    pub(crate) fn pc_of(&self, task: &Task, cx: &App) -> PcKind {
        runs_on(task, self.this_pc(cx), self.has_other_pc(cx))
    }

    pub(crate) fn store(&self) -> &Store {
        &self.store
    }

    pub(crate) fn next_time(&self, task: &Task, cx: &App) -> Option<DateTime<Utc>> {
        next_time(
            task.repeat,
            task.time,
            self.now(cx).max(task.counts_from),
            &Local,
        )
    }

    pub(crate) fn is_wanted(&self, task_id: &str) -> bool {
        self.wanted.iter().any(|wanted| wanted.task_id == task_id)
    }

    pub(crate) fn run_of_session(&self, session: &str) -> Option<&Run> {
        self.store
            .runs
            .values()
            .find(|run| run.session.as_deref() == Some(session))
    }

    fn note_interrupted_runs(&mut self, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let this_pc = self.this_pc(cx);
        let interrupted: Vec<Run> = self
            .store
            .runs
            .values()
            // The Coordinator goes on with its tasks by itself.
            .filter(|run| run.pc == this_pc && run.state.is_active() && run.work.is_none())
            .cloned()
            .collect();
        for mut run in interrupted {
            run.state = RunState::Interrupted;
            self.store.save_run(run, now);
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        cx.notify();
        self.store.clean_up(self.now(cx));
        let saved = Saved {
            store: self.store.clone(),
            files_there: self.files_there.clone(),
            waiting: self.waiting.clone(),
        };
        let store = KeyValueStore::global(cx);
        let before = std::mem::replace(&mut self.save_job, Job::ready(()));
        self.save_job = cx.background_spawn(async move {
            // An older list must not be written after a newer one.
            before.await;
            if let Some(saved) = serde_json::to_string(&saved).log_err() {
                store.write_kvp(STORE_KEY.into(), saved).await.log_err();
            }
        });
    }

    fn save_run(&mut self, run: Run, cx: &mut Context<Self>) {
        let now = self.now(cx);
        if run.state == RunState::Done {
            for older in self.store.runs.values_mut() {
                if older.task_id == run.task_id && older.id != run.id {
                    older.seen.clear();
                }
            }
        }
        self.store.save_run(run, now);
        self.save(cx);
        self.share(cx);
    }

    // The list of tasks.

    pub(crate) fn save_task(&mut self, mut task: Task, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let is_same_time = self
            .store
            .tasks
            .get(&task.id)
            .is_some_and(|known| known.repeat == task.repeat && known.time == task.time);
        if !is_same_time {
            // A time earlier today would otherwise count as missed.
            task.counts_from = now;
            self.waiting.remove(&task.id);
        }
        self.store.save_task(task, now);
        self.save(cx);
        self.share(cx);
        self.look_at_files(cx);
    }

    pub(crate) fn delete_task(&mut self, task_id: &str, cx: &mut Context<Self>) {
        let Some(mut task) = self.store.tasks.get(task_id).cloned() else {
            return;
        };
        task.is_deleted = true;
        self.wanted.retain(|wanted| wanted.task_id != task_id);
        let active: Vec<String> = self
            .store
            .runs_of(task_id)
            .iter()
            .filter(|run| run.state.is_active())
            .map(|run| run.id.clone())
            .collect();
        for run_id in active {
            self.stop(&run_id, cx).detach_and_log_err(cx);
        }
        let now = self.now(cx);
        self.store.save_task(task, now);
        self.save(cx);
        self.share(cx);
    }

    // The other PC.

    fn answer_the_other_pc(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let on_share = this.clone();
        self.link.update(cx, |link, _| {
            link.handle(SHARE, move |body, cx| {
                let answer = on_share
                    .update(cx, |this, cx| {
                        let shared: Shared = serde_json::from_slice(&body)?;
                        this.take_over(shared, cx);
                        anyhow::Ok(serde_json::to_vec(&this.shared())?)
                    })
                    .flatten();
                Job::ready(answer)
            });
            link.handle(ASK, move |body, cx| {
                let answer = this
                    .update(cx, |this, cx| {
                        match serde_json::from_slice(&body)? {
                            Ask::RunNow { task_id } => this.want(&task_id, None, None, cx),
                            Ask::Stop { run_id } => {
                                this.stop(&run_id, cx).detach_and_log_err(cx);
                            }
                        }
                        anyhow::Ok(Vec::new())
                    })
                    .flatten();
                Job::ready(answer)
            });
        });
    }

    fn shared(&self) -> Shared {
        Shared {
            store: self.store.clone(),
            files_not_in_git: self.files_here.clone(),
        }
    }

    fn take_over(&mut self, shared: Shared, cx: &mut Context<Self>) {
        let is_changed = self.store.merge(shared.store);
        self.stop_runs_of_deleted_tasks(cx);
        let are_files_changed = self.files_there != shared.files_not_in_git;
        self.files_there = shared.files_not_in_git;
        self.is_up_to_date = true;
        if is_changed || are_files_changed {
            self.save(cx);
        }
        if is_changed {
            self.look_at_files(cx);
        }
    }

    /// Without a connection, the other PC could not ask to stop them.
    fn stop_runs_of_deleted_tasks(&mut self, cx: &mut Context<Self>) {
        let this_pc = self.this_pc(cx);
        for run in self.store.runs.values() {
            let is_deleted = self
                .store
                .tasks
                .get(&run.task_id)
                .is_none_or(|task| task.is_deleted);
            if run.pc != this_pc || !run.state.is_active() || !is_deleted {
                continue;
            }
            if let Some(index) = self
                .active
                .iter()
                .position(|active| active.run_id == run.id)
                && let Some(chat) = self.active.remove(index).chat
            {
                chat.update(cx, |chat, cx| chat.stop(cx))
                    .detach_and_log_err(cx);
            }
            if let Some(work) = run.work
                && let Some(orchestrator) = Orchestrator::global(cx)
            {
                orchestrator
                    .update(cx, |orchestrator, cx| orchestrator.stop_task(work, cx))
                    .detach_and_log_err(cx);
            }
        }
    }

    fn share(&mut self, cx: &mut Context<Self>) {
        if !self.is_connected(cx) {
            return;
        }
        let Some(body) = serde_json::to_vec(&self.shared()).log_err() else {
            return;
        };
        let answer = self
            .link
            .update(cx, |link, cx| link.request(SHARE, body, cx));
        self.sharing = cx.spawn(async move |this, cx| {
            let answer = async { anyhow::Ok(serde_json::from_slice::<Shared>(&answer.await?)?) };
            match answer.await {
                Ok(shared) => {
                    this.update(cx, |this, cx| this.take_over(shared, cx)).ok();
                }
                // They compare their lists again when they are connected again.
                Err(error) => log::warn!("scheduled tasks: could not share the list: {error:#}"),
            }
        });
    }

    fn ask(&mut self, ask: Ask, cx: &mut Context<Self>) -> Job<Result<()>> {
        let body = match serde_json::to_vec(&ask) {
            Ok(body) => body,
            Err(error) => return Job::ready(Err(error.into())),
        };
        let answer = self.link.update(cx, |link, cx| link.request(ASK, body, cx));
        cx.background_spawn(async move {
            answer.await?;
            Ok(())
        })
    }

    /// The other PC cannot see files that are not in Git, so it is told about them.
    fn look_at_files(&mut self, cx: &mut Context<Self>) {
        let Some(sync) = PcSync::global(cx) else {
            return;
        };
        let projects: Vec<TaskProject> = self
            .store
            .listed_tasks()
            .into_iter()
            .flat_map(|task| task.projects.clone())
            .collect();
        if projects.is_empty() || !self.has_other_pc(cx) {
            return;
        }
        // Zed cannot read the project list of a window while it handles a click in
        // that window, so this waits until that is done.
        self.looking_at_files = cx.spawn(async move |this, cx| {
            let folders = projects
                .iter()
                .map(|project| project.folders.clone())
                .collect();
            let places = cx.update(|cx| sync.read(cx).find_here(folders, cx)).await;
            this.update(cx, |this, cx| {
                let sync = sync.read(cx);
                let files: FilesNotInGit = projects
                    .iter()
                    .zip(places)
                    .filter_map(|(project, place)| {
                        let repositories = sync.not_in_git(&place?);
                        let files: usize = repositories.iter().map(|one| one.files.len()).sum();
                        (files > 0).then(|| (project.key(), files))
                    })
                    .collect();
                if this.files_here != files {
                    this.files_here = files;
                    this.share(cx);
                }
            })
            .ok();
        });
    }

    // Running.

    /// Everything that did not run because a PC is off.
    pub(crate) fn missed(&self, cx: &App) -> Vec<Missed> {
        let now = self.now(cx);
        let this_pc = self.this_pc(cx);
        self.store
            .listed_tasks()
            .into_iter()
            .filter_map(|task| {
                let due = due(task, &self.store.runs, now, &Local)?;
                // One that only waits for its model did not run either.
                let is_going_to_run = self.wanted.iter().any(|wanted| {
                    wanted.task_id == task.id && (wanted.due.is_none() || wanted.model.is_some())
                });
                if now - due.at < BEFORE_MISSED
                    || is_going_to_run
                    || self.waits_for_person(&task.id)
                {
                    return None;
                }
                let pc = self.pc_of(task, cx);
                let pc_off = if pc != this_pc && !self.is_connected(cx) {
                    pc
                } else if pc == this_pc && models::needs_laptop_that_is_off(&task.model, cx) {
                    my_pcs_ui::model_pc(cx)
                } else {
                    return None;
                };
                Some(Missed {
                    is_waiting: self.waiting.get(&task.id) == Some(&due.at),
                    task: task.clone(),
                    at: due.at,
                    pc_off,
                })
            })
            .collect()
    }

    pub(crate) fn wait(&mut self, missed: &Missed, cx: &mut Context<Self>) {
        self.waiting.insert(missed.task.id.clone(), missed.at);
        self.save(cx);
    }

    /// Does a missed run on this PC, with a model that is available here.
    pub(crate) fn run_here(&mut self, missed: &Missed, model: String, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let due = due(&missed.task, &self.store.runs, now, &Local);
        self.want(&missed.task.id, due, Some(model), cx);
    }

    pub(crate) fn run_now(&mut self, task_id: &str, cx: &mut Context<Self>) -> Job<Result<()>> {
        let Some(task) = self.store.tasks.get(task_id) else {
            return Job::ready(Ok(()));
        };
        if self.pc_of(task, cx) == self.this_pc(cx) {
            self.want(task_id, None, None, cx);
            return Job::ready(Ok(()));
        }
        self.ask(
            Ask::RunNow {
                task_id: task_id.to_string(),
            },
            cx,
        )
    }

    fn want(
        &mut self,
        task_id: &str,
        due: Option<Due>,
        model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        match self
            .wanted
            .iter_mut()
            .find(|wanted| wanted.task_id == task_id)
        {
            Some(waiting) => {
                if model.is_some() {
                    waiting.model = model;
                }
            }
            None => self.wanted.push(Wanted {
                task_id: task_id.to_string(),
                due,
                model,
            }),
        }
        self.start_next(cx);
        cx.notify();
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        let now = self.now(cx);
        if now - self.last_look > WAS_ASLEEP {
            self.awake_since = now;
            self.is_up_to_date = false;
            self.share(cx);
        }
        self.last_look = now;
        let is_other_pc_heard = !self.has_other_pc(cx)
            || self.is_up_to_date
            || now - self.awake_since >= WAIT_FOR_OTHER_PC;
        if is_other_pc_heard {
            self.notice_due_runs(cx);
        }
        self.start_next(cx);
        // The page tells about times, and those pass.
        cx.notify();
    }

    fn notice_due_runs(&mut self, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let this_pc = self.this_pc(cx);
        let mut found: Vec<(String, Due)> = self
            .store
            .listed_tasks()
            .into_iter()
            .filter(|task| self.pc_of(task, cx) == this_pc)
            .filter_map(|task| Some((task.id.clone(), due(task, &self.store.runs, now, &Local)?)))
            .collect();
        let ids: HashSet<&String> = found.iter().map(|(id, _)| id).collect();
        self.noticed.retain(|id, _| ids.contains(id));
        found.sort_by_key(|(_, due)| due.at);
        for (id, due) in found {
            let first = self
                .noticed
                .entry(id.clone())
                .or_insert_with(|| (due.clone(), now));
            if first.0.at != due.at {
                *first = (due, now);
            }
            let first = first.0.clone();
            if !self.is_wanted(&id) {
                self.wanted.push(Wanted {
                    task_id: id,
                    due: Some(first),
                    model: None,
                });
            }
        }
    }

    /// Changes that nobody looked at yet never pile up.
    fn waits_for_person(&self, task_id: &str) -> bool {
        self.store.runs_of(task_id).iter().any(|run| {
            matches!(run.state, RunState::Review(_))
                || (run.work.is_some() && run.state.is_active())
        })
    }

    /// The Coordinator can move its tasks to the other PC.
    fn works_here(&self, run: &Run, cx: &App) -> bool {
        let Some(work) = run.work else {
            return true;
        };
        Orchestrator::global(cx)
            .and_then(|orchestrator| orchestrator.read(cx).task(work, cx))
            .is_some_and(|task| task.pc == self.this_pc(cx))
    }

    /// One at a time, so that a small PC does not get everything at once after it
    /// was off.
    fn start_next(&mut self, cx: &mut Context<Self>) {
        let this_pc = self.this_pc(cx);
        let is_busy = self.store.runs.values().any(|run| {
            run.pc == this_pc && run.state == RunState::Working && self.works_here(run, cx)
        });
        if is_busy {
            return;
        }
        let now = self.now(cx);
        let mut index = 0;
        while let Some(wanted) = self.wanted.get(index).cloned() {
            let task = self
                .store
                .tasks
                .get(&wanted.task_id)
                .filter(|task| !task.is_deleted)
                .cloned();
            let is_still_due = wanted.due.as_ref().is_none_or(|wanted_due| {
                task.as_ref().is_some_and(|task| {
                    due(task, &self.store.runs, now, &Local)
                        .is_some_and(|due| due.at == wanted_due.at)
                })
            });
            let Some(task) = task.filter(|_| is_still_due) else {
                self.wanted.remove(index);
                continue;
            };
            if self.waits_for_person(&task.id) {
                // Then it is not late because a PC was off.
                if let Some(due) = self
                    .wanted
                    .get_mut(index)
                    .and_then(|wanted| wanted.due.as_mut())
                {
                    due.is_late = false;
                }
                index += 1;
                continue;
            }
            let model = wanted.model.clone().unwrap_or(task.model.clone());
            // A local model needs time after the PC was started. When it takes too
            // long, the run starts to say what is wrong.
            let may_wait = models::needs_laptop_that_is_off(&model, cx)
                || self
                    .noticed
                    .get(&task.id)
                    .is_some_and(|(_, since)| now - *since < WAIT_FOR_MODEL);
            if wanted.due.is_some() && may_wait && !models::is_available(&model, cx) {
                index += 1;
                continue;
            }
            self.wanted.remove(index);
            self.start(task, wanted.due, model, cx);
            return;
        }
    }

    fn start(&mut self, task: Task, due: Option<Due>, model: String, cx: &mut Context<Self>) {
        let now = self.now(cx);
        let covers_from = match &due {
            Some(due) => due.covers_from,
            None => covers_from(&task, &self.store.runs, now, now, &Local),
        };
        let not_included = task
            .projects
            .iter()
            .filter_map(|project| {
                Some(NotIncluded {
                    project: project.name.clone(),
                    files: *self.files_there.get(&project.key())?,
                    pc: self.this_pc(cx).other(),
                })
            })
            .collect();
        let run = Run {
            id: uuid::Uuid::new_v4().to_string(),
            task_id: task.id.clone(),
            pc: self.this_pc(cx),
            due_at: due.as_ref().map(|due| due.at),
            is_late: due.as_ref().is_some_and(|due| due.is_late),
            covers_from,
            started_at: now,
            state: RunState::Working,
            session: None,
            work: None,
            not_included,
            seen: Default::default(),
            changed_at: now,
        };
        self.waiting.remove(&task.id);
        self.noticed.remove(&task.id);
        let starting = cx.spawn({
            let run = run.clone();
            async move |this, cx| {
                let result = start_run(&this, &task, &run, model, cx).await;
                this.update(cx, |this, cx| this.started(&run.id, result, cx))
                    .ok();
            }
        });
        self.active.push(Active {
            run_id: run.id.clone(),
            chat: None,
            _changes: None,
            _starting: starting,
        });
        self.save_run(run, cx);
    }

    fn started(
        &mut self,
        run_id: &str,
        result: Result<(Doing, git_changes::SeenCommits)>,
        cx: &mut Context<Self>,
    ) {
        let (doing, seen) = match result {
            Ok(started) => started,
            Err(error) => {
                self.set_state(
                    run_id,
                    RunState::Failed(texts::sentence(&format!("{error:#}"))),
                    cx,
                );
                return;
            }
        };
        let Some(mut run) = self.store.runs.get(run_id).cloned() else {
            return;
        };
        run.seen = seen;
        let chat = match doing {
            Doing::Chat(chat) => chat,
            Doing::Work(work) => {
                run.work = Some(work);
                self.active.retain(|active| active.run_id != run_id);
                self.save_run(run, cx);
                self.follow_work(cx);
                return;
            }
        };
        run.session = Some(chat.read(cx).session_id(cx).0.to_string());
        let changes = cx.subscribe(&chat, {
            let run_id = run.id.clone();
            move |this, chat, _: &StateChanged, cx| this.follow(&run_id, &chat, cx)
        });
        if let Some(active) = self
            .active
            .iter_mut()
            .find(|active| active.run_id == run_id)
        {
            active.chat = Some(chat.clone());
            active._changes = Some(changes);
        }
        self.save_run(run, cx);
        self.follow(run_id, &chat, cx);
    }

    fn follow(&mut self, run_id: &str, chat: &Entity<TaskChat>, cx: &mut Context<Self>) {
        let state = match chat.read(cx).state() {
            ChatState::Working | ChatState::Idle => RunState::Working,
            ChatState::NeedsPermission | ChatState::AsksQuestion => RunState::NeedsInput,
            ChatState::Finished => RunState::Done,
            ChatState::Stopped => RunState::Stopped,
            ChatState::Failed(reason) => RunState::Failed(reason.to_string()),
        };
        self.set_state(run_id, state, cx);
    }

    /// Takes over how the tasks of the Coordinator on this PC are doing.
    fn follow_work(&mut self, cx: &mut Context<Self>) {
        let Some(orchestrator) = Orchestrator::global(cx) else {
            return;
        };
        let this_pc = self.this_pc(cx);
        let changed: Vec<Run> = self
            .store
            .runs
            .values()
            .filter(|run| run.pc == this_pc)
            .filter_map(|run| {
                // It can be moved to the other PC.
                let task = orchestrator.read(cx).task(run.work?, cx)?.row.task;
                let state = state_of_work(&task, &run.state);
                let session = task.chat.as_ref().map(|chat| chat.session.clone());
                (state != run.state || session != run.session).then(|| Run {
                    state,
                    session,
                    ..run.clone()
                })
            })
            .collect();
        if changed.is_empty() {
            return;
        }
        for run in changed {
            self.save_run(run, cx);
        }
        self.start_next(cx);
    }

    fn set_state(&mut self, run_id: &str, state: RunState, cx: &mut Context<Self>) {
        let Some(mut run) = self.store.runs.get(run_id).cloned() else {
            return;
        };
        let is_active = state.is_active();
        if run.state != state {
            run.state = state;
            self.save_run(run, cx);
        }
        if !is_active {
            self.active.retain(|active| active.run_id != run_id);
        }
        // What asks this may be in the middle of an update of its own.
        let this = cx.weak_entity();
        cx.defer(move |cx| {
            this.update(cx, |this, cx| this.start_next(cx)).ok();
        });
    }

    pub(crate) fn stop(&mut self, run_id: &str, cx: &mut Context<Self>) -> Job<Result<()>> {
        let Some(run) = self.store.runs.get(run_id) else {
            return Job::ready(Ok(()));
        };
        if run.pc != self.this_pc(cx) {
            return self.ask(
                Ask::Stop {
                    run_id: run_id.to_string(),
                },
                cx,
            );
        }
        if let Some(work) = run.work
            && let Some(orchestrator) = Orchestrator::global(cx)
        {
            return orchestrator.update(cx, |orchestrator, cx| orchestrator.stop_task(work, cx));
        }
        let chat = self
            .active
            .iter()
            .find(|active| active.run_id == run_id)
            .and_then(|active| active.chat.clone());
        let stopping = match chat {
            Some(chat) => chat.update(cx, |chat, cx| chat.stop(cx)),
            None => Job::ready(Ok(())),
        };
        self.set_state(run_id, RunState::Stopped, cx);
        stopping
    }
}

fn state_of_work(task: &orchestrator::Task, before: &RunState) -> RunState {
    match &task.state {
        State::Waiting | State::Working { .. } => RunState::Working,
        State::NeedsInput(problem) => match problem {
            Problem::Permission(_)
            | Problem::Question(_)
            | Problem::UseModel(_)
            | Problem::Interrupted { .. }
            | Problem::CheckFailed => RunState::NeedsInput,
            Problem::SignIn(_) => RunState::Failed("Claude is not signed in on this PC.".into()),
            Problem::Stopped { .. } => RunState::Stopped,
            Problem::Failed(reason) => RunState::Failed(texts::sentence(reason)),
        },
        State::Review { .. } => RunState::Review(Changes {
            files: task.files.len(),
            tests: task.tests.map(|tests| match tests.failed {
                0 => "tests pass".to_string(),
                1 => "1 test fails".to_string(),
                failed => format!("{failed} tests fail"),
            }),
        }),
        // Throwing away what a failed run left does not make it a run that worked.
        State::Done(Ending::Discarded)
            if matches!(before, RunState::Failed(_) | RunState::Stopped) =>
        {
            before.clone()
        }
        State::Done(_) => RunState::Done,
    }
}

async fn start_run(
    tasks: &WeakEntity<ScheduledTasks>,
    task: &Task,
    run: &Run,
    model: String,
    cx: &mut AsyncApp,
) -> Result<(Doing, git_changes::SeenCommits)> {
    let sync = cx
        .update(|cx| PcSync::global(cx))
        .context("the list of projects is not there")?;
    let places = cx
        .update(|cx| {
            let projects = task
                .projects
                .iter()
                .map(|project| project.folders.clone())
                .collect();
            sync.read(cx).find_here(projects, cx)
        })
        .await;
    let mut projects: Vec<ProjectPlace> = Vec::new();
    let mut folders: Option<PathList> = None;
    let mut not_here: Vec<&str> = Vec::new();
    for (project, place) in task.projects.iter().zip(places) {
        match place {
            Some(place) => {
                projects.push(ProjectPlace {
                    name: project.name.clone(),
                    folders: place.ordered_paths().cloned().collect::<Vec<PathBuf>>(),
                });
                folders.get_or_insert(place);
            }
            None => not_here.push(&project.name),
        }
    }
    let folders = folders.with_context(|| match not_here.as_slice() {
        [] => "this task has no project".to_string(),
        names => format!("{} is not on this PC", names.join(", ")),
    })?;

    let seen = tasks.read_with(cx, |tasks, _| {
        tasks
            .store
            .runs_of(&task.id)
            .into_iter()
            .find(|run| run.state == RunState::Done)
            .map(|run| run.seen.clone())
            .unwrap_or_default()
    })?;
    let executor = cx.background_executor().clone();
    let covers_from = run.covers_from;
    let get_commits = task.get_commits;
    let (projects, changes) = cx
        .background_spawn(async move {
            let changes =
                git_changes::collect(&projects, covers_from, &seen, get_commits, &executor).await;
            (projects, changes)
        })
        .await;
    let context = texts::context_for_agent(run, task.may, &projects, &not_here, &changes.text);
    let (agent, model) = models::agent_and_model(&model);
    if needs_own_copy(task.may) {
        let [folder] = folders.paths() else {
            anyhow::bail!("a task can only change a project that has one folder");
        };
        let orchestrator = cx
            .update(|cx| Orchestrator::global(cx))
            .context("the Coordinator is off")?;
        let work = Unattended {
            title: task.name.clone(),
            prompt: task.prompt.clone(),
            context,
            model: orchestrator::Model {
                agent: agent.to_string(),
                model,
                name: task.model_name.clone(),
            },
            may: task.may,
        };
        let adding = orchestrator.update(cx, |orchestrator, cx| {
            orchestrator.add_unattended(folder.clone(), work, cx)
        });
        return Ok((Doing::Work(adding.await?), changes.seen));
    }
    let chat = task_chats::start(
        NewTaskChat {
            folders,
            agent,
            model,
            profile: None,
            may: Some(task.may),
            title: task.name.clone().into(),
            prompt: vec![format!("{} ", task.prompt).into(), context_block(context)],
        },
        cx,
    )
    .await?;
    Ok((Doing::Chat(chat), changes.seen))
}
