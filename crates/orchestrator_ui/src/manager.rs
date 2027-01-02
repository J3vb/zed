//! Runs the tasks of this PC and shows those of the other one.

use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use agent_ui::thread_metadata_store::ThreadMetadataStore;
use anyhow::{Context as _, Result, anyhow, ensure};
use chrono::Utc;
use collections::{HashMap, HashSet};
use futures::{FutureExt as _, StreamExt as _, channel::mpsc, select_biased};
use gpui::{
    App, AppContext as _, AsyncApp, Context, Entity, EventEmitter, Global, SharedString,
    Subscription, Task, TaskExt as _, WeakEntity,
};
use orchestrator::{
    Chat, Claim, Ending, Group, Model, NewTask, Permission, Problem, Protected, Queue, Settings,
    Slots, State, TaskId, TaskSetup, UsageReport,
    worktree::{self, Merged},
};
use pc_link::{PcKind, PcLink, PcLinkEvent};
use pc_sync::{PcSync, ProjectFolder, other_pc};
use util::{ResultExt as _, path_list::PathList};
use uuid::Uuid;

use crate::{
    board::{Act, Ask, Board, LeftBehind, MAX_DONE, Row, ToPush, Unsent},
    chat, models,
    running::RunningTask,
};

const CHANNEL: &str = "orchestrator";
const BOARD_NOTE: &str = "other_board";
const UNSENT_NOTE: &str = "unsent";
const LEFT_BEHIND_NOTE: &str = "left_behind";
const ASKED_THERE_NOTE: &str = "asked_there";
const OFF_NOTE: &str = "off_since";
const TO_PUSH_NOTE: &str = "to_push";
const RUNS_ON_NOTE: &str = "runs_on";
const OLD_COORDINATORS_NOTE: &str = "old_coordinators";
const SETUP_NOTE: &str = "setup:";
const TIME_BETWEEN_NEWS: Duration = Duration::from_millis(250);
/// For the minutes behind a task, and a model that went on or off.
const LOOK_AGAIN: Duration = Duration::from_secs(20);

/// Longer than it takes to notice that the laptop is off.
const NOTICED_LATE_MILLISECONDS: i64 = 3 * 60 * 1000;
const KEEP_COPY_MILLISECONDS: i64 = 60 * 60 * 1000;

pub fn now() -> i64 {
    Utc::now().timestamp_millis()
}

pub struct Unattended {
    pub title: String,
    pub prompt: String,
    /// What the agent also gets with the prompt.
    pub context: String,
    pub model: Model,
    pub may: agent_settings::May,
}

pub enum OrchestratorEvent {
    /// Something for the person, to show in the chat of the coordinator.
    Problem(String),
}

/// A task as the person sees it.
#[derive(Clone, Debug)]
pub struct Shown {
    pub row: Row,
    pub pc: PcKind,
    /// The other PC can not be reached, and this is how long already.
    pub off_since: Option<i64>,
}

pub struct Orchestrator {
    pub(crate) queue: Queue,
    pub(crate) folder: PathBuf,
    pub(crate) running: HashMap<TaskId, RunningTask>,
    /// Git works on these tasks, so nothing else may.
    pub(crate) busy: HashSet<TaskId>,
    /// Their copies of the project are gone, or have to stay.
    tidied: HashSet<TaskId>,
    /// Two merges at once in one project would be in each other's way.
    merging: HashMap<String, Rc<futures::lock::Mutex<()>>>,
    other: Board,
    off_since: Option<i64>,
    /// Copies of the project that nothing uses any more.
    pub(crate) left_behind: Vec<LeftBehind>,
    /// Requests of the coordinator on the other PC.
    pub(crate) asked_there: BTreeSet<Uuid>,
    /// Zed is closing, so nothing new starts.
    pub(crate) is_closing: bool,
    unsent: Vec<Unsent>,
    to_push: BTreeMap<String, ToPush>,
    /// The person wants to wait until the laptop is back for these.
    wait_for_laptop: HashSet<TaskId>,
    /// Where new tasks run, when it is not the PC where they start.
    runs_on: Option<PcKind>,
    pub(crate) projects: HashMap<PathBuf, ProjectFolder>,
    looking_up: HashSet<PathBuf>,
    /// When the names of the projects were looked up the last time.
    named: Option<std::time::Instant>,
    pub(crate) plans: crate::plans::PlanReader,
    /// Coordinators that were opened since Zed started.
    pub(crate) new_coordinators:
        HashMap<String, (agent_ui::ThreadId, WeakEntity<agent_ui::AgentPanel>)>,
    /// Chats that are not a coordinator any more.
    old_coordinators: BTreeSet<String>,
    wake: mpsc::UnboundedSender<()>,
    _loop: Task<()>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<OrchestratorEvent> for Orchestrator {}

struct GlobalOrchestrator(Entity<Orchestrator>);

impl Global for GlobalOrchestrator {}

pub(crate) fn init(folder: PathBuf, cx: &mut App) -> Result<()> {
    let queue = Queue::open(&folder, now())?;
    let orchestrator = cx.new(|cx| Orchestrator::new(queue, folder, cx));
    cx.set_global(GlobalOrchestrator(orchestrator));
    Ok(())
}

impl Orchestrator {
    pub fn global(cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<GlobalOrchestrator>()
            .map(|orchestrator| orchestrator.0.clone())
    }

    pub(crate) fn new(queue: Queue, folder: PathBuf, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        if let Some(link) = PcLink::global(cx) {
            let this = cx.weak_entity();
            link.update(cx, |link, _| {
                link.handle(CHANNEL, move |body, cx| {
                    let this = this.clone();
                    cx.spawn(async move |cx| {
                        let this = this.upgrade().context("Zed is closing")?;
                        answer(this, serde_json::from_slice(&body)?, cx).await
                    })
                })
            });
            subscriptions.push(cx.subscribe(&link, |this, _, event, cx| match event {
                PcLinkEvent::Connected => this.connected(cx),
                PcLinkEvent::Disconnected => {
                    if this.off_since.is_none() {
                        this.off_since = Some(now());
                        this.queue.set_note(OFF_NOTE, &this.off_since).log_err();
                    }
                    cx.notify();
                }
                PcLinkEvent::Asked | PcLinkEvent::RoleChanged => {}
            }));
        }
        let (wake, woken) = mpsc::unbounded();
        let mut this = Self {
            other: note(&queue, BOARD_NOTE),
            off_since: note(&queue, OFF_NOTE),
            unsent: note(&queue, UNSENT_NOTE),
            left_behind: note(&queue, LEFT_BEHIND_NOTE),
            asked_there: note(&queue, ASKED_THERE_NOTE),
            is_closing: false,
            to_push: note(&queue, TO_PUSH_NOTE),
            runs_on: note(&queue, RUNS_ON_NOTE),
            old_coordinators: note(&queue, OLD_COORDINATORS_NOTE),
            queue,
            folder,
            wait_for_laptop: HashSet::default(),
            running: HashMap::default(),
            busy: HashSet::default(),
            merging: HashMap::default(),
            projects: HashMap::default(),
            new_coordinators: HashMap::default(),
            tidied: HashSet::default(),
            looking_up: HashSet::default(),
            named: None,
            plans: Default::default(),
            _loop: Self::keep_working(woken, cx),
            wake,
            _subscriptions: subscriptions,
        };
        this.use_new_names();
        this.limit_agents(cx);
        crate::earlier::tidy(cx);
        if this.is_connected(cx) {
            this.connected(cx);
        }
        this.changed(cx);
        this
    }

    /// The person can open the chat of a task before the task itself goes on.
    fn limit_agents(&self, cx: &mut App) {
        for task in self.queue.tasks(None) {
            if let (Some(may), Some(worktree), Some(chat)) = (task.may, &task.worktree, &task.chat)
            {
                let agent = project::AgentId::new(chat.agent.clone());
                task_chats::limit_agent(&agent, Path::new(&worktree.path), Some(may), cx);
            }
        }
    }

    /// Makes a task on this PC for work that nobody watches.
    pub fn add_unattended(
        &mut self,
        folder: PathBuf,
        work: Unattended,
        cx: &mut Context<Self>,
    ) -> Task<Result<TaskId>> {
        let looking = self.look_up(folder, cx);
        cx.spawn(async move |this, cx| {
            let project = looking.await?;
            let new = NewTask {
                project: project.key,
                title: work.title,
                prompt: work.prompt,
                kind: orchestrator::Kind::Code,
                model: Some(work.model),
                start_after: None,
                model_allowed: true,
                request: None,
                may: Some(work.may),
                context: Some(work.context),
            };
            this.update(cx, |this, cx| this.add(new, this.this_pc(cx), cx))?
                .await
        })
    }

    /// Stops a task, on whichever PC it runs.
    pub fn stop_task(&mut self, id: TaskId, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.act(id, Act::Stop, cx)
    }

    /// Call this after every change.
    pub(crate) fn changed(&mut self, cx: &mut Context<Self>) {
        // Only fails when Zed is closing.
        self.wake.unbounded_send(()).ok();
        cx.notify();
    }

    fn keep_working(mut woken: mpsc::UnboundedReceiver<()>, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |this, cx| {
            let mut sent = None;
            loop {
                let mut timer = cx.background_executor().timer(LOOK_AGAIN).fuse();
                select_biased! {
                    event = woken.next() => if event.is_none() { return },
                    _ = timer => {}
                }
                cx.background_executor().timer(TIME_BETWEEN_NEWS).await;
                while woken.next().now_or_never().flatten().is_some() {}
                let Ok(board) = this.update(cx, |this, cx| {
                    if !this.is_closing {
                        this.start_tasks(cx);
                        this.tidy(cx);
                    }
                    this.refresh_names(cx);
                    if this.is_paired(cx) {
                        this.agree(cx);
                    }
                    this.tell_coordinators(cx);
                    this.plans.refresh(cx);
                    cx.notify();
                    this.is_connected(cx).then(|| this.board(cx))
                }) else {
                    return;
                };
                let Some(board) = board.filter(|board| sent.as_ref() != Some(board)) else {
                    continue;
                };
                let asking = this.update(cx, |this, cx| {
                    this.ask::<Board>(Ask::News(Box::new(board.clone())), cx)
                });
                let Ok(asking) = asking else {
                    return;
                };
                sent = match asking.await {
                    Ok(there) => {
                        let got = this.update(cx, |this, cx| this.got_board(there, cx));
                        if got.is_err() {
                            return;
                        }
                        Some(board)
                    }
                    Err(error) => {
                        log::debug!("orchestrator: the other PC did not get the tasks: {error:#}");
                        None
                    }
                };
            }
        })
    }

    pub fn this_pc(&self, cx: &App) -> PcKind {
        PcLink::global(cx).map_or(PcKind::Desktop, |link| link.read(cx).this_pc())
    }

    /// Whether there is another PC at all.
    pub fn is_paired(&self, cx: &App) -> bool {
        PcLink::global(cx).is_some_and(|link| link.read(cx).paired_pc().is_some())
    }

    pub fn is_connected(&self, cx: &App) -> bool {
        PcLink::global(cx).is_some_and(|link| link.read(cx).status().is_connected())
    }

    pub(crate) fn ask<T: serde::de::DeserializeOwned + 'static>(
        &self,
        ask: Ask,
        cx: &mut Context<Self>,
    ) -> Task<Result<T>> {
        let Some(link) = PcLink::global(cx) else {
            return Task::ready(Err(anyhow!("there is no other PC")));
        };
        let body = match serde_json::to_vec(&ask) {
            Ok(body) => body,
            Err(error) => return Task::ready(Err(error.into())),
        };
        let asking = link.update(cx, |link, cx| link.request(CHANNEL, body, cx));
        cx.spawn(async move |_, _| Ok(serde_json::from_slice(&asking.await?)?))
    }

    fn connected(&mut self, cx: &mut Context<Self>) {
        self.off_since = None;
        self.queue.set_note(OFF_NOTE, &self.off_since).log_err();
        self.send_unsent(cx);
        self.changed(cx);
    }

    fn send_unsent(&mut self, cx: &mut Context<Self>) {
        for unsent in self.unsent.clone() {
            let id = unsent.row.task.id;
            let asking = self.ask::<()>(
                Ask::Add {
                    id,
                    task: Box::new(unsent.new),
                    folder: unsent.folder,
                },
                cx,
            );
            cx.spawn(async move |this, cx| {
                asking.await?;
                this.update(cx, |this, cx| {
                    this.unsent.retain(|unsent| unsent.row.task.id != id);
                    this.save_unsent();
                    this.changed(cx);
                })
            })
            .detach_and_log_err(cx);
        }
    }

    fn save_unsent(&self) {
        self.queue.set_note(UNSENT_NOTE, &self.unsent).log_err();
    }

    pub(crate) fn board(&self, cx: &App) -> Board {
        let mut older = BTreeMap::<String, usize>::new();
        let mut done = 0;
        let mut rows: Vec<Row> = Vec::new();
        for task in self.queue.tasks(None).into_iter().rev() {
            if task.group() == Group::Done {
                done += 1;
                if done > MAX_DONE {
                    *older.entry(task.project.clone()).or_default() += 1;
                    continue;
                }
            }
            rows.push(self.row(task, cx));
        }
        rows.reverse();
        Board {
            rows,
            older,
            names: self.queue.names().clone(),
            coordinators: self
                .queue
                .coordinators()
                .map(|(project, chat)| (project.clone(), chat.clone()))
                .collect(),
            old_coordinators: self.old_coordinators.clone(),
            slots: self.queue.slots(),
            used_slots: self.queue.used_here(),
            to_push: self.to_push.clone(),
            local_model: self.queue.local_model().cloned(),
            models: models::available(cx),
            plans: self.plans.plans(),
            plans_at: self.plans.read_at(),
        }
    }

    fn row(&self, task: &orchestrator::Task, cx: &App) -> Row {
        Row {
            waiting_for: self.queue.waiting_for(task),
            question: self
                .running
                .get(&task.id)
                .filter(|_| matches!(task.state, State::NeedsInput(Problem::Permission(_))))
                .and_then(|running| chat::question(running.chat.read(cx).thread().read(cx), cx)),
            task: task.clone(),
        }
    }

    /// The tasks of a project on both PCs, the oldest first.
    pub fn tasks(&self, project: &str, cx: &App) -> Vec<Shown> {
        let project = self.queue.name_of(project);
        let this_pc = self.this_pc(cx);
        let there = other_pc(this_pc);
        let off_since = self.other_off_since(cx);
        let mut shown: Vec<Shown> = self
            .queue
            .tasks(Some(project))
            .into_iter()
            .map(|task| Shown {
                row: self.row(task, cx),
                pc: this_pc,
                off_since: None,
            })
            .collect();
        if self.is_paired(cx) {
            let there = self
                .other
                .rows
                .iter()
                .chain(self.unsent.iter().map(|unsent| &unsent.row))
                .filter(|row| row.task.project == project)
                .map(|row| Shown {
                    row: row.clone(),
                    pc: there,
                    off_since,
                });
            for row in there {
                // A task that was just sent can be in both lists for a moment.
                if !shown
                    .iter()
                    .any(|known| known.row.task.id == row.row.task.id)
                {
                    shown.push(row);
                }
            }
        }
        shown.sort_by_key(|shown| (shown.row.task.created, shown.row.task.id));
        shown
    }

    /// Done tasks that are not in [`Self::tasks`].
    pub fn older_tasks(&self, project: &str) -> usize {
        let project = self.queue.name_of(project);
        self.other.older.get(project).copied().unwrap_or(0)
    }

    pub fn task(&self, id: TaskId, cx: &App) -> Option<Shown> {
        if let Ok(task) = self.queue.task(id) {
            return Some(Shown {
                row: self.row(task, cx),
                pc: self.this_pc(cx),
                off_since: None,
            });
        }
        let row = self
            .other
            .rows
            .iter()
            .chain(self.unsent.iter().map(|unsent| &unsent.row))
            .find(|row| row.task.id == id)?;
        Some(Shown {
            row: row.clone(),
            pc: other_pc(self.this_pc(cx)),
            off_since: self.other_off_since(cx),
        })
    }

    /// The task that a chat belongs to.
    pub fn task_of_chat(&self, agent: &str, session: &str) -> Option<TaskId> {
        if let Some(task) = self.queue.task_of_chat(agent, session) {
            return Some(task.id);
        }
        self.other
            .rows
            .iter()
            .find(|row| {
                row.task
                    .chat
                    .as_ref()
                    .is_some_and(|chat| chat.agent == agent && chat.session == session)
            })
            .map(|row| row.task.id)
    }

    /// The project that a chat coordinates.
    pub fn project_of_coordinator(&self, agent: &str, session: &str) -> Option<&str> {
        self.queue
            .coordinators()
            .find(|(_, chat)| chat.agent == agent && chat.session == session)
            .map(|(project, _)| project.as_str())
    }

    /// Whether this chat is a coordinator on one of the PCs.
    pub(crate) fn is_coordinator(&self, chat: &Chat) -> bool {
        self.queue.coordinators().any(|(_, known)| known == chat)
            || self.other.coordinators.values().any(|known| known == chat)
    }

    /// How long the other PC is off, as far as this one knows.
    pub fn other_off_since(&self, cx: &App) -> Option<i64> {
        if !self.is_paired(cx) || self.is_connected(cx) {
            return None;
        }
        Some(self.off_since.unwrap_or_else(now))
    }

    /// The models on a PC.
    pub fn models(&self, pc: PcKind, cx: &App) -> Vec<Model> {
        if pc == self.this_pc(cx) {
            models::available(cx)
        } else {
            self.other.models.clone()
        }
    }

    pub fn plans(&self) -> (crate::board::Plans, Option<i64>) {
        let (here, there) = (self.plans.plans(), self.other.plans);
        let plans = crate::board::Plans {
            claude: here.claude.or(there.claude),
            chatgpt: here.chatgpt.or(there.chatgpt),
        };
        (plans, self.plans.read_at().max(self.other.plans_at))
    }

    /// The name of the model that runs on an own PC, also while that one is off.
    pub fn local_model_name(&self, cx: &App) -> Option<String> {
        self.queue
            .local_model()
            .or(self
                .other
                .local_model
                .as_ref()
                .filter(|_| self.is_paired(cx)))
            .map(|model| model.name.clone())
    }

    pub fn local_model(&self, _: &App) -> Option<Model> {
        self.queue.local_model().cloned()
    }

    pub(crate) fn waits_for_laptop(&self, id: TaskId) -> bool {
        self.wait_for_laptop.contains(&id)
    }

    pub(crate) fn wait_for_laptop(&mut self, tasks: &[TaskId], cx: &mut Context<Self>) {
        self.wait_for_laptop.extend(tasks);
        cx.notify();
    }

    /// The slots of the local model. Both PCs together use one model.
    pub fn local_slots(&self, _: &App) -> Slots {
        let mut slots = self.queue.slots();
        if self.other.local_model.as_ref() == self.queue.local_model() {
            slots.waiting += self.other.slots.waiting;
        }
        slots
    }

    pub fn project_name(&self, project: &str) -> SharedString {
        let project = self.queue.name_of(project);
        self.projects
            .values()
            .find(|known| known.key == project)
            .map(|known| known.name.clone())
            .or_else(|| {
                let folder = PathBuf::from(self.queue.folder(project)?);
                Some(folder.file_name()?.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "Project".into())
            .into()
    }

    pub fn settings(&self) -> &Settings {
        self.queue.settings()
    }

    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut Settings),
        cx: &mut Context<Self>,
    ) -> Result<()> {
        let mut settings = self.settings().clone();
        change(&mut settings);
        self.queue.set_settings(settings)?;
        self.changed(cx);
        Ok(())
    }

    pub fn task_setup(&self, project: &str) -> TaskSetup {
        let project = self.queue.name_of(project);
        let names = self.queue.names().iter();
        let old = names.filter(|(_, new)| *new == project).map(|(old, _)| old);
        std::iter::once(project)
            .chain(old.map(String::as_str))
            .find_map(|name| {
                let setup = self.queue.note(&format!("{SETUP_NOTE}{name}"));
                setup.log_err().flatten()
            })
            .unwrap_or_default()
    }

    pub fn set_task_setup(&self, project: &str, setup: &TaskSetup) -> Result<()> {
        let project = self.queue.name_of(project);
        self.queue
            .set_note(&format!("{SETUP_NOTE}{project}"), setup)
    }

    pub fn runs_on(&self) -> Option<PcKind> {
        self.runs_on
    }

    /// The PC for a new task when nobody chose one.
    pub fn default_pc(&self, cx: &App) -> PcKind {
        let this_pc = self.this_pc(cx);
        self.runs_on
            .filter(|_| self.is_paired(cx))
            .unwrap_or(this_pc)
    }

    pub fn set_runs_on(&mut self, pc: Option<PcKind>, cx: &mut Context<Self>) -> Result<()> {
        self.queue.set_note(RUNS_ON_NOTE, &pc)?;
        self.runs_on = pc;
        self.changed(cx);
        Ok(())
    }

    /// The name of a project that both PCs know. Looks it up when it is new.
    pub fn project(&mut self, folder: &Path, cx: &mut Context<Self>) -> Option<ProjectFolder> {
        if let Some(project) = self.projects.get(folder) {
            return Some(project.clone());
        }
        if self.looking_up.insert(folder.to_path_buf()) {
            let looking = self.look_up(folder.to_path_buf(), cx);
            looking.detach_and_log_err(cx);
        }
        None
    }

    pub fn known_project(&self, folder: &Path) -> Option<&ProjectFolder> {
        self.projects.get(folder)
    }

    pub(crate) fn look_up(
        &self,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) -> Task<Result<ProjectFolder>> {
        let describing = match PcSync::global(cx) {
            Some(sync) => sync
                .read(cx)
                .describe(vec![PathList::new(std::slice::from_ref(&folder))], cx),
            None => Task::ready(vec![(
                PathList::default(),
                vec![ProjectFolder {
                    key: folder.to_string_lossy().into_owned(),
                    old_keys: Vec::new(),
                    name: folder
                        .file_name()
                        .map_or_else(|| "Project".into(), |name| name.to_string_lossy().into()),
                    git_address: None,
                    inside: String::new(),
                }],
            )]),
        };
        let chats = ThreadMetadataStore::try_global(cx);
        cx.spawn(async move |this, cx| {
            let project = describing
                .await
                .into_iter()
                .flat_map(|(_, folders)| folders)
                .next()
                .context("this project has no folder")?;
            // A new name can bring two coordinators together.
            if let Some(chats) = chats {
                chats.read_with(cx, |chats, _| chats.reload_task()).await;
            }
            this.update(cx, |this, cx| {
                this.looking_up.remove(&folder);
                let project = this.found_project(&folder, project, cx)?;
                cx.notify();
                Ok(project)
            })?
        })
    }

    /// Makes a task on one of the PCs. It waits when that PC is off.
    pub fn add(
        &mut self,
        mut new: NewTask,
        pc: PcKind,
        cx: &mut Context<Self>,
    ) -> Task<Result<TaskId>> {
        new.project = self.queue.name_of(&new.project).to_string();
        let (this_pc, added) = (self.this_pc(cx), now());
        // The code of the other task is on the PC where that one runs.
        let pc = new
            .start_after
            .and_then(|first| self.task(first, cx))
            .map_or(pc, |first| first.pc);
        if pc == this_pc {
            let result = self.queue.add(new, added);
            self.changed(cx);
            return Task::ready(result);
        }
        let Some(folder) = self
            .projects
            .values()
            .find(|project| project.key == new.project)
            .cloned()
        else {
            return Task::ready(Err(anyhow!("This project is not open")));
        };
        // This PC can have the project without Git, while the other one has it from there.
        if folder.git_address.is_none() && !folder.key.starts_with("git:") {
            return Task::ready(Err(anyhow!(
                "The {} can only work on projects that are on GitHub or another Git server",
                pc.lowercase()
            )));
        }
        let id = TaskId::new_v4();
        let row = match shown_before_sending(id, &new, added) {
            Ok(row) => row,
            Err(error) => return Task::ready(Err(error)),
        };
        self.unsent.push(Unsent { row, new, folder });
        self.save_unsent();
        if self.is_connected(cx) {
            self.send_unsent(cx);
        }
        cx.notify();
        Task::ready(Ok(id))
    }

    /// Does what the person clicked, on the PC where the task runs.
    pub fn act(&mut self, id: TaskId, act: Act, cx: &mut Context<Self>) -> Task<Result<()>> {
        let this_pc = self.this_pc(cx);
        if self.queue.task(id).is_ok() {
            return self.act_here(id, act, this_pc, cx);
        }
        if let Some(index) = self
            .unsent
            .iter()
            .position(|unsent| unsent.row.task.id == id)
        {
            if act == Act::Stop {
                self.unsent.remove(index);
                self.save_unsent();
                cx.notify();
                return Task::ready(Ok(()));
            }
        }
        let there = other_pc(this_pc);
        if !self.is_connected(cx) {
            return Task::ready(Err(anyhow!(
                "The {} is off. This works again when it is back",
                there.lowercase()
            )));
        }
        self.ask(
            Ask::Act {
                task: id,
                act,
                by: this_pc,
            },
            cx,
        )
    }

    fn act_here(
        &mut self,
        id: TaskId,
        act: Act,
        by: PcKind,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        if self.busy.contains(&id) {
            return Task::ready(Err(anyhow!("Zed is still working on this task")));
        }
        let result = match act {
            Act::Stop => return self.stop(id, by, cx),
            Act::Approve => return self.approve(id, cx),
            Act::Discard => return self.discard(id, cx),
            Act::Continue => self.queue.go_on(id, None, now()),
            Act::RunAgain(again) => self.queue.run_command_again(id, again, now()),
            Act::UseModel(model) => self.queue.use_model(id, model, now()),
            Act::AskForChanges(message) => self.queue.ask_for_changes(id, message, now()),
            Act::Message(message) => match self.queue.task(id).map(|task| &task.state) {
                Ok(State::Review { .. }) => self.queue.ask_for_changes(id, message, now()),
                Ok(State::NeedsInput(
                    Problem::Stopped { .. } | Problem::Failed(_) | Problem::CheckFailed,
                )) => self.queue.go_on(id, Some(message), now()),
                Ok(_) => Err(anyhow!(
                    "Only a task that is ready for review, stopped or failed can get a message"
                )),
                Err(error) => Err(error),
            },
            Act::ReviewAnyway => self.queue.review_anyway(id, now()),
            Act::FixConflicts => self.queue.fix_conflicts(id, now()),
            Act::Answer(answer, question) => {
                let thread = self
                    .running
                    .get(&id)
                    .map(|running| running.chat.read(cx).thread().clone());
                match thread {
                    Some(thread) if chat::answer(&thread, answer, &question, cx) => Ok(()),
                    _ => Err(anyhow!(
                        "This question is not open anymore, so nothing was answered"
                    )),
                }
            }
        };
        self.changed(cx);
        Task::ready(result)
    }

    fn stop(&mut self, id: TaskId, by: PcKind, cx: &mut Context<Self>) -> Task<Result<()>> {
        let worktree = match self.queue.task(id) {
            Ok(task) => task.worktree.clone(),
            Err(error) => return Task::ready(Err(error)),
        };
        // First, so that the end of the chat does not count as the end of the task.
        let stopped = self
            .queue
            .stopped(id, by.lowercase().into(), Vec::new(), now());
        if let Err(error) = stopped {
            return Task::ready(Err(error));
        }
        self.count(id, cx);
        let stopping = self
            .running
            .remove(&id)
            .map(|running| running.chat.update(cx, |chat, cx| chat.stop(cx)));
        self.changed(cx);
        cx.spawn(async move |this, cx| {
            if let Some(stopping) = stopping {
                stopping.await.log_err();
            }
            let Some(worktree) = worktree else {
                return Ok(());
            };
            let files = cx
                .background_spawn(async move { worktree::changed_files(&worktree).await })
                .await?;
            this.update(cx, |this, cx| {
                this.queue.set_files(id, files)?;
                this.changed(cx);
                Ok(())
            })?
        })
    }

    pub(crate) fn project_folder(&self, project: &str) -> Result<PathBuf> {
        self.queue
            .folder(project)
            .map(PathBuf::from)
            .context("This project is not on this PC")
    }

    fn lock(&mut self, project: &str) -> Rc<futures::lock::Mutex<()>> {
        self.merging.entry(project.to_string()).or_default().clone()
    }

    fn approve(&mut self, id: TaskId, cx: &mut Context<Self>) -> Task<Result<()>> {
        let ready = self.queue.task(id).and_then(|task| {
            ensure!(
                matches!(task.state, State::Review { .. }),
                "This task is not ready for review"
            );
            let worktree = task.worktree.clone().context("this task has no changes")?;
            Ok((
                self.project_folder(&task.project)?,
                worktree,
                task.title.clone(),
                task.project.clone(),
            ))
        });
        let (project, worktree, title, key) = match ready {
            Ok(ready) => ready,
            Err(error) => return Task::ready(Err(error)),
        };
        let lock = self.lock(&key);
        self.busy.insert(id);
        self.running.remove(&id);
        let working = cx.spawn(async move |this, cx| {
            let _turn = lock.lock().await;
            let merged = cx
                .background_spawn({
                    let (project, worktree) = (project.clone(), worktree.clone());
                    async move { worktree::approve(&project, &worktree, &title).await }
                })
                .await?;
            let conflicts = match merged {
                Merged::Yes => None,
                Merged::Conflicts(files) => Some(files),
            };
            let is_merged = conflicts.is_none();
            this.update(cx, |this, _| match conflicts {
                None => {
                    let to_push = this.to_push.entry(key).or_insert_with(|| ToPush {
                        branch: worktree.into.clone(),
                        changes: 0,
                    });
                    to_push.branch = worktree.into.clone();
                    to_push.changes += 1;
                    this.save_to_push();
                    this.queue.ended(id, Ending::Approved, now())
                }
                Some(files) => this.queue.has_conflicts(id, files, now()),
            })??;
            if is_merged {
                this.update(cx, |this, cx| {
                    this.clean_up(id, project, worktree, cx)
                        .detach_and_log_err(cx)
                })?;
            }
            Ok(())
        });
        self.when_done(id, working, cx)
    }

    fn save_to_push(&self) {
        self.queue.set_note(TO_PUSH_NOTE, &self.to_push).log_err();
    }

    /// Approved work that is not on GitHub yet, and the PC that has it.
    pub fn to_push(&self, project: &str, cx: &App) -> Vec<(PcKind, ToPush)> {
        let project = self.queue.name_of(project);
        let this_pc = self.this_pc(cx);
        let there = self
            .is_connected(cx)
            .then(|| self.other.to_push.get(project))
            .flatten()
            .map(|to_push| (other_pc(this_pc), to_push.clone()));
        let here = self
            .to_push
            .get(project)
            .map(|to_push| (this_pc, to_push.clone()));
        here.into_iter().chain(there).collect()
    }

    /// Pushes approved work, or stops asking about it.
    pub fn push(
        &mut self,
        project: &str,
        pc: PcKind,
        is_wanted: bool,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let project = self.queue.name_of(project).to_string();
        if pc != self.this_pc(cx) {
            let ask = if is_wanted {
                Ask::Push { project }
            } else {
                Ask::DoNotPush { project }
            };
            return self.ask(ask, cx);
        }
        if !is_wanted {
            self.to_push.remove(&project);
            self.save_to_push();
            self.changed(cx);
            return Task::ready(Ok(()));
        }
        let (Some(to_push), Ok(folder)) = (
            self.to_push.get(&project).cloned(),
            self.project_folder(&project),
        ) else {
            return Task::ready(Err(anyhow!("There is nothing to push")));
        };
        let lock = self.lock(&project);
        cx.spawn(async move |this, cx| {
            let _turn = lock.lock().await;
            cx.background_spawn(async move { worktree::push(&folder, &to_push.branch).await })
                .await?;
            this.update(cx, |this, cx| {
                this.to_push.remove(&project);
                this.save_to_push();
                this.changed(cx);
            })
        })
    }

    fn discard(&mut self, id: TaskId, cx: &mut Context<Self>) -> Task<Result<()>> {
        let ready = self.queue.task(id).and_then(|task| {
            ensure!(
                matches!(task.state, State::Review { .. } | State::NeedsInput(_)),
                "Stop this task first"
            );
            let project = self.project_folder(&task.project)?;
            Ok(task.worktree.clone().map(|worktree| (project, worktree)))
        });
        let worktree = match ready {
            Ok(ready) => ready,
            Err(error) => return Task::ready(Err(error)),
        };
        self.busy.insert(id);
        self.count(id, cx);
        let stopping = self
            .running
            .remove(&id)
            .map(|running| running.chat.update(cx, |chat, cx| chat.stop(cx)));
        let working = cx.spawn(async move |this, cx| {
            if let Some(stopping) = stopping {
                stopping.await.log_err();
            }
            if let Some((project, worktree)) = worktree {
                this.update(cx, |this, cx| this.clean_up(id, project, worktree, cx))?
                    .await?;
            }
            this.update(cx, |this, _| this.queue.ended(id, Ending::Discarded, now()))?
        });
        self.when_done(id, working, cx)
    }

    fn when_done(
        &mut self,
        id: TaskId,
        working: Task<Result<()>>,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        cx.notify();
        // Goes on when the button that started it is gone.
        let (sender, receiver) = futures::channel::oneshot::channel();
        cx.spawn(async move |this, cx| {
            let result = working.await;
            this.update(cx, |this, cx| {
                this.busy.remove(&id);
                this.changed(cx);
            })
            .ok();
            if let Err(Err(error)) = sender.send(result) {
                log::error!("orchestrator: {error:#}");
            }
        })
        .detach();
        cx.spawn(async move |_, _| receiver.await.context("Zed is closing")?)
    }

    /// The branch with all commits is in the target now, or was thrown away.
    fn clean_up(
        &mut self,
        id: TaskId,
        project: PathBuf,
        worktree: orchestrator::Worktree,
        cx: &mut Context<Self>,
    ) -> Task<Result<()>> {
        let chat = self.queue.task(id).ok().and_then(|task| task.chat.clone());
        cx.spawn(async move |_, cx| {
            crate::running::leave_worktree(chat, Path::new(&worktree.path), &project, cx).await?;
            cx.background_spawn(async move { worktree::remove(&project, &worktree).await })
                .await
        })
    }

    pub fn is_busy(&self, id: TaskId) -> bool {
        self.busy.contains(&id)
    }

    /// What a task changed, as text.
    pub fn changes(&self, id: TaskId, cx: &mut Context<Self>) -> Task<Result<String>> {
        match self.queue.task(id) {
            Ok(task) => match task.worktree.clone() {
                Some(worktree) => {
                    cx.background_spawn(async move { worktree::changes(&worktree).await })
                }
                None => Task::ready(Ok(String::new())),
            },
            Err(_) => self.ask(Ask::Changes(id), cx),
        }
    }

    /// The work of both PCs together. Without the other one when that is off.
    pub fn usage(&self, from: i64, to: i64, cx: &mut Context<Self>) -> Task<Result<UsageReport>> {
        let here = self.queue.usage(from..to);
        let there = self
            .is_connected(cx)
            .then(|| self.ask::<UsageReport>(Ask::Usage { from, to }, cx));
        cx.spawn(async move |_, _| {
            let mut usage = here?;
            if let Some(there) = there {
                match there.await {
                    Ok(there) => usage.add(there),
                    Err(error) => log::debug!("orchestrator: no usage of the other PC: {error:#}"),
                }
            }
            Ok(usage)
        })
    }

    /// A model that disappears can leave a chat waiting for an answer for ever, or
    /// make it fail. Those tasks wait in the queue until the laptop is back.
    fn wait_for_model(&mut self, cx: &mut Context<Self>) {
        if !my_pcs_ui::is_laptop_model_off(cx) {
            return;
        }
        let just_before = now() - NOTICED_LATE_MILLISECONDS;
        let without_model: Vec<(TaskId, bool)> = self
            .queue
            .tasks(None)
            .into_iter()
            .filter(|task| task.model.as_ref().is_some_and(Model::is_local))
            .filter(|task| !self.busy.contains(&task.id))
            .filter(|task| {
                // The check goes on without a model.
                self.running
                    .get(&task.id)
                    .is_some_and(|running| running.finishing.is_none())
            })
            .filter_map(|task| match &task.state {
                State::Working { command: None, .. } => Some((task.id, true)),
                State::NeedsInput(Problem::Failed(_)) if task.changed > just_before => {
                    Some((task.id, false))
                }
                _ => None,
            })
            .collect();
        for (id, is_working) in without_model {
            if is_working {
                let by = self.this_pc(cx);
                self.stop(id, by, cx).detach_and_log_err(cx);
            }
            self.queue.go_on(id, None, now()).log_err();
        }
    }

    fn start_tasks(&mut self, cx: &mut Context<Self>) {
        self.wait_for_model(cx);
        let (model, works) = models::local(cx);
        // Both PCs can use the same model, which is on the laptop.
        let is_same = model.is_some() && model == self.other.local_model;
        let elsewhere = if is_same && self.is_connected(cx) {
            self.other.used_slots
        } else {
            0
        };
        self.queue.set_used_elsewhere(elsewhere);
        self.queue.set_local_model(model, works);
        let Some(claims) = self.queue.start(now()).log_err() else {
            return;
        };
        for claim in claims {
            self.run(claim, cx);
        }
    }

    /// Removes the copies of tasks that only found something out.
    fn tidy(&mut self, cx: &mut Context<Self>) {
        if let Some(left) = self.left_behind.pop() {
            self.save_left_behind();
            crate::moving::remove(left, self, cx);
            return;
        }
        let before = now() - KEEP_COPY_MILLISECONDS;
        let found = self.queue.tasks(None).into_iter().find_map(|task| {
            let worktree = task.worktree.clone()?;
            let is_old = task.state == State::Done(Ending::NoChanges)
                && task.changed < before
                && !self.busy.contains(&task.id)
                && !self.tidied.contains(&task.id)
                && self
                    .running
                    .get(&task.id)
                    .is_none_or(|running| !running.chat.read(cx).state().is_active());
            is_old.then(|| (task.id, task.project.clone(), task.changed, worktree))
        });
        let Some((id, project, changed, worktree)) = found else {
            return;
        };
        self.tidied.insert(id);
        let Some(folder) = self.project_folder(&project).log_err() else {
            return;
        };
        self.busy.insert(id);
        let working = cx.spawn(async move |this, cx| {
            let looking = worktree.clone();
            let files = cx
                .background_spawn(async move { worktree::changed_files(&looking).await })
                .await?;
            // The person went on with it by hand.
            if !files.is_empty() {
                return Ok(());
            }
            this.update(cx, |this, cx| {
                this.running.remove(&id);
                this.clean_up(id, folder, worktree, cx)
            })?
            .await?;
            this.update(cx, |this, _| {
                this.queue.ended(id, Ending::NoChanges, changed)
            })?
        });
        self.when_done(id, working, cx).detach_and_log_err(cx);
    }

    fn run(&mut self, claim: Claim, cx: &mut Context<Self>) {
        let (id, run) = (claim.task.id, claim.task.run);
        let folder = self.folder.join("worktrees");
        let working = cx.spawn(async move |this, cx| -> Result<()> {
            crate::running::start(&this, claim, folder, cx).await
        });
        cx.spawn(async move |this, cx| {
            if let Err(error) = working.await {
                log::error!("orchestrator: a task did not start: {error:#}");
                this.update(cx, |this, cx| {
                    let problem = match error.downcast_ref::<crate::running::SignInFirst>() {
                        Some(agent) => Problem::SignIn(agent.0.clone()),
                        None => Problem::Failed(format!("{error:#}")),
                    };
                    this.running.remove(&id);
                    this.queue.needs(id, run, problem, now()).log_err();
                    this.changed(cx);
                })
                .ok();
            }
        })
        .detach();
    }

    fn tell_coordinators(&mut self, cx: &mut Context<Self>) {
        let Some(reports) = self.queue.take_reports(now()).log_err() else {
            return;
        };
        for report in reports {
            let is_from_there = report
                .tasks
                .iter()
                .filter_map(|task| task.request)
                .any(|request| self.asked_there.contains(&request));
            // Without the other PC, the coordinator goes on in its chat on this one.
            if !is_from_there || !self.is_connected(cx) {
                crate::coordinator::tell(self, report, self.this_pc(cx), cx);
                continue;
            }
            let asking = self.ask::<()>(Ask::Report(Box::new(report.clone())), cx);
            cx.spawn(async move |this, cx| {
                if let Err(error) = asking.await {
                    log::info!("orchestrator: the results did not get there: {error:#}");
                    this.update(cx, |this, cx| {
                        crate::coordinator::tell(this, report, this.this_pc(cx), cx)
                    })
                    .ok();
                }
            })
            .detach();
        }
    }

    pub(crate) fn save_left_behind(&self) {
        self.queue
            .set_note(LEFT_BEHIND_NOTE, &self.left_behind)
            .log_err();
    }

    pub(crate) fn remember_asked_there(&mut self, request: Option<Uuid>) {
        if let Some(request) = request
            && self.asked_there.insert(request)
        {
            self.queue
                .set_note(ASKED_THERE_NOTE, &self.asked_there)
                .log_err();
        }
    }

    pub(crate) fn got_board(&mut self, mut board: Board, cx: &mut Context<Self>) {
        board.use_new_names(&self.queue);
        if !board.old_coordinators.is_subset(&self.old_coordinators) {
            self.old_coordinators
                .extend(board.old_coordinators.iter().cloned());
            self.save_old_coordinators();
        }
        if self.other != board {
            // A slot can be free now.
            self.changed(cx);
            self.queue.set_note(BOARD_NOTE, &board).log_err();
            self.other = board;
            self.agree(cx);
            cx.notify();
        }
    }

    /// Takes over what the other PC knows about names and coordinators. The chat of
    /// its coordinator can arrive later than its board, so this looks each time.
    pub(crate) fn agree(&mut self, cx: &mut Context<Self>) {
        let has_chats =
            ThreadMetadataStore::try_global(cx).is_some_and(|chats| chats.read(cx).is_loaded());
        if !has_chats {
            return;
        }
        for (old, new) in self.other.names.clone() {
            self.rename_project(&old, &new, cx).log_err();
        }
        for (project, chat) in self.other.coordinators.clone() {
            if self.old_coordinators.contains(&chat.session) {
                continue;
            }
            let known = self.queue.coordinator(&project).cloned();
            let is_new = match &known {
                None => true,
                Some(known) if self.old_coordinators.contains(&known.session) => true,
                // Both PCs made one while they were apart. They have to agree on one.
                Some(known) => {
                    *known != chat
                        && crate::open::is_here(&chat, cx)
                        && if crate::open::is_here(known, cx) {
                            chat.session < known.session
                        } else {
                            !self.has_unsent_text(&project, cx)
                        }
                }
            };
            if !is_new {
                continue;
            }
            let result = self.queue.set_coordinator(&project, chat);
            if result.log_err().is_some()
                && let Some(known) = known
            {
                crate::earlier::name(&known, cx);
            }
            cx.notify();
        }
    }

    /// Looks whether a project got a Git address, and with that another name.
    fn refresh_names(&mut self, cx: &mut Context<Self>) {
        let now = cx.background_executor().now();
        let is_due = self
            .named
            .is_none_or(|named| now.saturating_duration_since(named) >= LOOK_AGAIN);
        let Some(sync) = PcSync::global(cx).filter(|_| is_due && !self.projects.is_empty()) else {
            return;
        };
        self.named = Some(now);
        let folders = self
            .projects
            .keys()
            .map(|folder| PathList::new(std::slice::from_ref(folder)))
            .collect();
        let describing = sync.read(cx).describe(folders, cx);
        cx.spawn(async move |this, cx| {
            let found = describing.await;
            this.update(cx, |this, cx| {
                for (paths, projects) in found {
                    let (Some(folder), Some(project)) =
                        (paths.paths().first(), projects.into_iter().next())
                    else {
                        continue;
                    };
                    let is_same = this.projects.get(folder).is_some_and(|known| {
                        known.key == this.queue.name_of(&project.key)
                            && known.git_address == project.git_address
                    });
                    if !is_same {
                        this.found_project(folder, project, cx).log_err();
                        this.changed(cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// Remembers a project, together with what it had under an earlier name.
    pub(crate) fn found_project(
        &mut self,
        folder: &Path,
        mut project: ProjectFolder,
        cx: &mut Context<Self>,
    ) -> Result<ProjectFolder> {
        if project.key.starts_with("git:") {
            for old in &project.old_keys {
                self.rename_project(old, &project.key, cx)?;
            }
        }
        project.key = self.queue.name_of(&project.key).to_string();
        self.queue
            .set_folder(&project.key, &folder.to_string_lossy())?;
        self.projects.insert(folder.to_path_buf(), project.clone());
        Ok(project)
    }

    fn rename_project(&mut self, old: &str, new: &str, cx: &mut Context<Self>) -> Result<()> {
        // A project only changes its name when it gets a Git address.
        if !old.starts_with("pc:") || !new.starts_with("git:") {
            return Ok(());
        }
        let coordinators = (
            self.queue.coordinator(old).cloned(),
            self.queue.coordinator(new).cloned(),
        );
        let (stays, goes) = match coordinators {
            (Some(one), Some(other)) if one != other => {
                // One without messages is not worth keeping.
                let key = |chat: &Chat, cx: &App| {
                    let is_empty = !crate::open::is_here(chat, cx);
                    (is_empty, chat.session.clone())
                };
                if key(&one, cx) < key(&other, cx) {
                    (Some(one), Some(other))
                } else {
                    (Some(other), Some(one))
                }
            }
            (one, other) => (one.or(other), None),
        };
        if !self.queue.rename_project(old, new, stays)? {
            return Ok(());
        }
        log::info!("orchestrator: a project got a Git address and another name");
        if let Some(goes) = goes {
            crate::earlier::name(&goes, cx);
        }
        self.use_new_names();
        self.changed(cx);
        Ok(())
    }

    fn use_new_names(&mut self) {
        let Self { queue, .. } = self;
        let rename = |name: &mut String| {
            let new = queue.name_of(name);
            let is_old = new != name;
            if is_old {
                *name = new.to_string();
            }
            is_old
        };
        for project in self.projects.values_mut() {
            rename(&mut project.key);
        }
        let mut unsent_changed = false;
        for unsent in &mut self.unsent {
            let old = unsent.folder.key.clone();
            rename(&mut unsent.row.task.project);
            rename(&mut unsent.new.project);
            if rename(&mut unsent.folder.key) {
                unsent.folder.old_keys.push(old);
                unsent_changed = true;
            }
        }
        let mut left_changed = false;
        for left in &mut self.left_behind {
            left_changed |= rename(&mut left.project);
        }
        let to_push_changed = rename_keys(&mut self.to_push, queue, |known, more| {
            known.changes += more.changes;
        });
        let new_coordinators = std::mem::take(&mut self.new_coordinators);
        for (mut project, chat) in new_coordinators {
            rename(&mut project);
            self.new_coordinators.entry(project).or_insert(chat);
        }
        self.other.use_new_names(queue);
        if unsent_changed {
            self.save_unsent();
        }
        if left_changed {
            self.save_left_behind();
        }
        if to_push_changed {
            self.save_to_push();
        }
    }

    fn has_unsent_text(&self, project: &str, cx: &App) -> bool {
        self.new_coordinators
            .get(project)
            .and_then(|(thread_id, panel)| {
                let panel = panel.upgrade()?;
                let view = panel.read(cx).conversation_view_for_id(thread_id, cx)?;
                view.read(cx).root_thread_view()
            })
            .is_some_and(|view| !view.read(cx).message_editor.read(cx).is_empty(cx))
    }

    pub fn permission(&self, action: Protected) -> Permission {
        self.settings().permission(action)
    }

    pub(crate) fn set_coordinator(
        &mut self,
        project: &str,
        chat: Chat,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.queue.set_coordinator(project, chat)?;
        self.changed(cx);
        Ok(())
    }

    /// The old coordinator stays a chat, and the other PC also stops using it.
    pub(crate) fn replace_coordinator(
        &mut self,
        project: &str,
        chat: Chat,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        if let Some(old) = self.queue.coordinator(project) {
            self.old_coordinators.insert(old.session.clone());
            self.save_old_coordinators();
        }
        self.set_coordinator(project, chat, cx)
    }

    fn save_old_coordinators(&self) {
        self.queue
            .set_note(OLD_COORDINATORS_NOTE, &self.old_coordinators)
            .log_err();
    }
}

/// Gives what is kept for each project to the new names.
pub(crate) fn rename_keys<T>(
    map: &mut BTreeMap<String, T>,
    queue: &Queue,
    add: impl Fn(&mut T, T),
) -> bool {
    let old: Vec<String> = map
        .keys()
        .filter(|project| queue.name_of(project) != project.as_str())
        .cloned()
        .collect();
    for project in &old {
        let Some(value) = map.remove(project) else {
            continue;
        };
        match map.entry(queue.name_of(project).to_string()) {
            std::collections::btree_map::Entry::Vacant(free) => {
                free.insert(value);
            }
            std::collections::btree_map::Entry::Occupied(mut known) => add(known.get_mut(), value),
        }
    }
    !old.is_empty()
}

fn note<T: serde::de::DeserializeOwned + Default>(queue: &Queue, name: &str) -> T {
    queue.note(name).log_err().flatten().unwrap_or_default()
}

/// The row of a task that the other PC does not know yet.
fn shown_before_sending(id: TaskId, new: &NewTask, now: i64) -> Result<Row> {
    let task = orchestrator::Task::new(id, new.clone(), now)?;
    Ok(Row {
        task,
        waiting_for: None,
        question: None,
    })
}

async fn answer(this: Entity<Orchestrator>, ask: Ask, cx: &mut AsyncApp) -> Result<Vec<u8>> {
    Ok(match ask {
        Ask::News(board) => {
            let board = this.update(cx, |this, cx| {
                this.got_board(*board, cx);
                this.board(cx)
            });
            serde_json::to_vec(&board)?
        }
        Ask::Act { task, act, by } => {
            this.update(cx, |this, cx| this.act_here(task, act, by, cx))
                .await?;
            serde_json::to_vec(&())?
        }
        Ask::Add {
            id,
            task,
            mut folder,
        } => {
            let sync = cx
                .update(|cx| PcSync::global(cx))
                .context("the PCs are not connected")?;
            let path = sync
                .update(cx, |sync, cx| sync.get_folder(folder.clone(), cx))
                .await?;
            this.update(cx, |this, cx| {
                this.queue
                    .set_folder(&task.project, &path.to_string_lossy())?;
                folder.key = this.queue.name_of(&folder.key).to_string();
                this.projects.insert(path, folder);
                this.remember_asked_there(task.request);
                this.queue.add_as(id, *task, now())?;
                this.changed(cx);
                anyhow::Ok(())
            })?;
            serde_json::to_vec(&())?
        }
        Ask::Take {
            task,
            folder,
            coordinator,
        } => {
            crate::moving::take(&this, *task, folder, coordinator, cx).await?;
            serde_json::to_vec(&())?
        }
        Ask::Report(report) => {
            this.update(cx, |this, cx| {
                let there = other_pc(this.this_pc(cx));
                crate::coordinator::tell(this, *report, there, cx)
            });
            serde_json::to_vec(&())?
        }
        Ask::Push { project } => {
            this.update(cx, |this, cx| {
                this.push(&project, this.this_pc(cx), true, cx)
            })
            .await?;
            serde_json::to_vec(&())?
        }
        Ask::DoNotPush { project } => {
            this.update(cx, |this, cx| {
                this.push(&project, this.this_pc(cx), false, cx)
            })
            .await?;
            serde_json::to_vec(&())?
        }
        Ask::Changes(task) => {
            let changes = this
                .update(cx, |this, cx| {
                    this.queue.task(task)?;
                    anyhow::Ok(this.changes(task, cx))
                })?
                .await?;
            serde_json::to_vec(&changes)?
        }
        Ask::Usage { from, to } => {
            let usage = this.read_with(cx, |this, _| this.queue.usage(from..to))?;
            serde_json::to_vec(&usage)?
        }
    })
}
