//! Keeps the skills, and looks back at chats when they are done.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use acp_thread::{AcpThread, AcpThreadEvent, ThreadStatus};
use agent_client_protocol::v2::schema as acp;
use agent_skills::{Skill as AgentSkill, SkillIndex, SkillSource, SkillsUpdatedHook};
use anyhow::{Context as _, Result};
use chrono::{DateTime, TimeDelta, Utc};
use db::kvp::KeyValueStore;
use fs::{Fs, RemoveOptions};
use futures::{StreamExt as _, channel::mpsc};
use gpui::{App, AppContext as _, Context, Entity, Subscription, Task, WeakEntity};
use parking_lot::RwLock;
use pc_link::{PcKind, PcLink, PcLinkEvent};
use pc_sync::{PcSync, ProjectFolder};
use util::{ResultExt as _, path_list::PathList};

use crate::{
    agent_link::{self, Handler, Server, SharedSkill, SharedText, Shelf},
    chat::{self, Chat},
    learn::{self, LookedBack, Proposal, Question, UsedSkill},
    models::{self, ModelChoice},
    store::{
        Cause, Content, Learned, Permission, SeenChat, SkillProject, SkillSettings, Store, Target,
        Waiting, WaitingReason, new_id, own_key,
    },
};

const STORE_KEY: &str = "learned_skills";
const QUEUE_KEY: &str = "learned_skills_queue";
const SHARE: &str = "learned-skills/share";

const LOOK_AGAIN: Duration = Duration::from_secs(10);
/// The person often reacts to an answer right away, and that belongs to the chat too.
const AFTER_ANSWER: TimeDelta = TimeDelta::seconds(45);
const AFTER_PROBLEM: TimeDelta = TimeDelta::minutes(10);
const MAX_TRIES: usize = 5;
const MAX_QUEUE: usize = 20;

/// A skill that the person wrote, or that is part of a project.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct OwnSkill {
    pub name: String,
    pub summary: String,
    pub path: PathBuf,
    /// The name of the project it is in.
    pub project: Option<String>,
    pub is_on: bool,
}

pub(crate) struct Skills {
    link: Option<Entity<PcLink>>,
    fs: Arc<dyn Fs>,
    store: Store,
    queue: Vec<Chat>,
    /// The chats that are open, to know when a model is needed.
    open_chats: Vec<WeakEntity<AcpThread>>,
    /// A subagent of these chats read text of others.
    read_text_from_others: HashSet<acp::SessionId>,
    looking_back: Option<Task<()>>,
    own: Vec<OwnSkill>,
    reading_own: Task<()>,
    /// What went wrong with the last thing that the person did.
    pub problem: Option<String>,
    shelf: Arc<RwLock<Shelf>>,
    server: Option<Arc<Server>>,
    used: mpsc::UnboundedSender<String>,
    writing: Task<()>,
    saving: Task<()>,
    sharing: Task<()>,
    _counting: Task<()>,
    _looking: Task<()>,
    _subscriptions: Vec<Subscription>,
}

/// Tells about these folders in a way that both PCs understand.
pub(crate) fn describe(paths: Vec<PathBuf>, cx: &mut App) -> Task<Vec<ProjectFolder>> {
    let Some(sync) = PcSync::global(cx).filter(|_| !paths.is_empty()) else {
        return Task::ready(Vec::new());
    };
    let described = sync.read(cx).describe(vec![PathList::new(&paths)], cx);
    cx.background_spawn(async move {
        described
            .await
            .into_iter()
            .flat_map(|(_, folders)| folders)
            .collect()
    })
}

fn read<T: serde::de::DeserializeOwned + Default>(key: &str, cx: &App) -> T {
    KeyValueStore::global(cx)
        .read_kvp(key)
        .log_err()
        .flatten()
        .and_then(|saved| serde_json::from_str(&saved).log_err())
        .unwrap_or_default()
}

impl Skills {
    pub fn new(link: Option<Entity<PcLink>>, fs: Arc<dyn Fs>, cx: &mut Context<Self>) -> Self {
        let (used, mut uses) = mpsc::unbounded::<String>();
        let mut subscriptions = vec![cx.observe_global::<SkillIndex>(|this, cx| {
            this.read_own_skills(cx);
        })];
        if let Some(link) = &link {
            subscriptions.push(cx.subscribe(link, |this, _, event, cx| match event {
                PcLinkEvent::Connected => this.share(cx),
                PcLinkEvent::Disconnected | PcLinkEvent::Asked | PcLinkEvent::RoleChanged => {}
            }));
        }
        let mut this = Self {
            link,
            fs,
            store: read(STORE_KEY, cx),
            queue: read(QUEUE_KEY, cx),
            open_chats: Vec::new(),
            read_text_from_others: HashSet::new(),
            looking_back: None,
            own: Vec::new(),
            reading_own: Task::ready(()),
            problem: None,
            shelf: Arc::default(),
            server: None,
            used,
            writing: Task::ready(()),
            saving: Task::ready(()),
            sharing: Task::ready(()),
            _counting: cx.spawn(async move |this, cx| {
                while let Some(key) = uses.next().await {
                    if this
                        .update(cx, |this, cx| this.count_use(&key, cx))
                        .is_err()
                    {
                        return;
                    }
                }
            }),
            _looking: cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(LOOK_AGAIN).await;
                    if this.update(cx, |this, cx| this.look(cx)).is_err() {
                        return;
                    }
                }
            }),
            _subscriptions: subscriptions,
        };
        this.answer_the_other_pc(cx);
        this.read_own_skills(cx);
        this.give_to_agents(cx);
        this.share(cx);
        this
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn own_skills(&self) -> &[OwnSkill] {
        &self.own
    }

    pub fn this_pc(&self, cx: &App) -> PcKind {
        self.link
            .as_ref()
            .map_or(PcKind::Laptop, |link| link.read(cx).this_pc())
    }

    pub fn shelf(&self) -> &Arc<RwLock<Shelf>> {
        &self.shelf
    }

    pub fn model(&self, cx: &App) -> Option<ModelChoice> {
        match &self.store.settings.model {
            Some((id, name)) => Some(ModelChoice {
                id: id.clone(),
                name: name.clone(),
            }),
            None => models::local_model(cx),
        }
    }

    // Keeping it.

    /// After every change of the store.
    fn changed(&mut self, cx: &mut Context<Self>) {
        self.save(cx);
        self.share(cx);
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.store.clean_up(Utc::now());
        self.write(STORE_KEY, serde_json::to_string(&self.store), cx);
        self.give_to_agents(cx);
        cx.notify();
        // The notes are part of the chats.
        cx.refresh_windows();
    }

    fn save_queue(&mut self, cx: &mut Context<Self>) {
        self.write(QUEUE_KEY, serde_json::to_string(&self.queue), cx);
    }

    fn write(
        &mut self,
        key: &'static str,
        value: serde_json::Result<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(value) = value.log_err() else {
            return;
        };
        let store = KeyValueStore::global(cx);
        let before = std::mem::replace(&mut self.saving, Task::ready(()));
        self.saving = cx.background_spawn(async move {
            // An older list must not be written after a newer one.
            before.await;
            store.write_kvp(key.into(), value).await.log_err();
        });
    }

    fn answer_the_other_pc(&mut self, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        let Some(link) = &self.link else {
            return;
        };
        link.update(cx, |link, _| {
            link.handle(SHARE, move |body, cx| {
                let answer = this
                    .update(cx, |this, cx| {
                        this.take_over(serde_json::from_slice(&body)?, cx);
                        anyhow::Ok(serde_json::to_vec(&this.store)?)
                    })
                    .flatten();
                Task::ready(answer)
            });
        });
    }

    fn take_over(&mut self, store: Store, cx: &mut Context<Self>) {
        if self.store.merge(store) {
            self.save(cx);
        }
    }

    fn share(&mut self, cx: &mut Context<Self>) {
        let Some(link) = self
            .link
            .clone()
            .filter(|link| link.read(cx).status().is_connected())
        else {
            return;
        };
        let Some(body) = serde_json::to_vec(&self.store).log_err() else {
            return;
        };
        let answer = link.update(cx, |link, cx| link.request(SHARE, body, cx));
        self.sharing = cx.spawn(async move |this, cx| {
            let answer = async { anyhow::Ok(serde_json::from_slice::<Store>(&answer.await?)?) };
            match answer.await {
                Ok(store) => {
                    this.update(cx, |this, cx| this.take_over(store, cx)).ok();
                }
                // They compare their skills again when they are connected again.
                Err(error) => log::warn!("skills: could not share them: {error:#}"),
            }
        });
    }

    // Giving it to agents.

    fn give_to_agents(&mut self, cx: &mut Context<Self>) {
        let mut shared: Vec<SharedSkill> = self
            .own
            .iter()
            .filter(|skill| skill.is_on && skill.project.is_none())
            .map(|skill| SharedSkill {
                key: own_key(&skill.name),
                name: skill.name.clone(),
                summary: skill.summary.clone(),
                project: None,
                text: SharedText::File(skill.path.clone()),
            })
            .collect();
        let mut files = Vec::new();
        for skill in self.store.listed().into_iter().filter(|skill| skill.is_on) {
            let Some(version) = skill.version() else {
                continue;
            };
            let summary = version.content.summary();
            if let Some(text) = agent_skills::format_skill_file(
                &skill.name,
                &summary,
                &version.content.steps,
                false,
            )
            .log_err()
            {
                files.push((skill.id.clone(), skill.name.clone(), text));
            }
            shared.push(SharedSkill {
                key: version.id.clone(),
                name: skill.name.clone(),
                summary,
                project: skill.project.clone(),
                text: SharedText::Steps(version.content.steps.clone()),
            });
        }
        self.shelf.write().skills = shared;

        let fs = self.fs.clone();
        let before = std::mem::replace(&mut self.writing, Task::ready(()));
        self.writing = cx.spawn(async move |_, cx| {
            before.await;
            let written = cx
                .background_spawn(async move { write_files(fs.as_ref(), files).await })
                .await;
            match written.log_err() {
                Some(true) => cx.update(|cx| {
                    if let Some(hook) = cx.try_global::<SkillsUpdatedHook>() {
                        (hook.0.clone())(cx);
                    }
                }),
                Some(false) | None => {}
            }
        });

        let is_shared = self.store.settings.share_with_agents;
        let this = cx.entity();
        // Other parts of Zed look at the skills when this changes.
        cx.defer(move |cx| agent_link::set_shared(&this, is_shared, cx));
    }

    pub fn agent_server(&mut self, _: &mut Context<Self>) -> Result<Arc<Server>> {
        if let Some(server) = &self.server {
            return Ok(server.clone());
        }
        let handler = Handler::new(self.shelf.clone(), self.used.clone());
        let server = Arc::new(Server::start(handler)?);
        self.server = Some(server.clone());
        Ok(server)
    }

    /// For the Zed Agent, with the folders that are open.
    pub fn for_folders(&self, open: &[ProjectFolder]) -> Vec<AgentSkill> {
        self.store
            .listed()
            .into_iter()
            .filter(|skill| skill.is_on && skill.is_for(open))
            .map(|skill| {
                let directory_path = skill_directory(&skill.id, &skill.name);
                AgentSkill {
                    name: skill.name.clone(),
                    description: skill.content().summary(),
                    source: SkillSource::Global,
                    skill_file_path: directory_path.join(agent_skills::SKILL_FILE_NAME),
                    directory_path,
                    load_warnings: Vec::new(),
                    disable_model_invocation: false,
                    embedded_body: None,
                }
            })
            .collect()
    }

    fn count_use(&mut self, key: &str, cx: &mut Context<Self>) {
        let pc = self.this_pc(cx);
        self.store.count_use(key, pc);
        self.write(STORE_KEY, serde_json::to_string(&self.store), cx);
        self.share(cx);
        cx.notify();
    }

    /// Read here and not only taken from the Zed Agent, because that one does not
    /// start for a person who only uses other agents.
    pub fn read_own_skills(&mut self, cx: &mut Context<Self>) {
        let fs = self.fs.clone();
        let reading = cx.background_spawn(async move {
            agent_skills::load_skills_from_directory(
                &fs,
                &agent_skills::global_skills_dir(),
                SkillSource::Global,
            )
            .await
        });
        self.reading_own = cx.spawn(async move |this, cx| {
            let global = reading.await.into_iter().flatten().collect();
            this.update(cx, |this, cx| this.set_own_skills(global, cx))
                .ok();
        });
    }

    fn set_own_skills(&mut self, global: Vec<AgentSkill>, cx: &mut Context<Self>) {
        let own = |skill: &AgentSkill, project: Option<String>| OwnSkill {
            name: skill.name.clone(),
            summary: skill.description.clone(),
            path: skill.skill_file_path.clone(),
            project,
            is_on: !skill.disable_model_invocation,
        };
        let mut skills: Vec<OwnSkill> = global.iter().map(|skill| own(skill, None)).collect();
        if let Some(index) = cx.try_global::<SkillIndex>() {
            for group in &index.project_skills {
                for skill in &group.skills {
                    skills.push(own(skill, Some(group.worktree_root_name.to_string())));
                }
            }
        }
        skills.sort_by(|one, other| (&one.name, &one.path).cmp(&(&other.name, &other.path)));
        skills.dedup_by(|one, other| one.path == other.path);
        if self.own != skills {
            self.own = skills;
            self.give_to_agents(cx);
            cx.notify();
        }
    }

    // What the person does.

    pub fn change_settings(
        &mut self,
        change: impl FnOnce(&mut SkillSettings),
        cx: &mut Context<Self>,
    ) {
        self.store.change_settings(Utc::now(), change);
        self.changed(cx);
    }

    pub fn set_undone(&mut self, learned: &str, is_undone: bool, cx: &mut Context<Self>) {
        self.store.set_undone(learned, is_undone, Utc::now());
        self.changed(cx);
    }

    pub fn set_on(&mut self, id: &str, is_on: bool, cx: &mut Context<Self>) {
        self.store
            .change_skill(id, Utc::now(), |skill| skill.is_on = is_on);
        self.changed(cx);
    }

    pub fn use_version(&mut self, id: &str, version: String, cx: &mut Context<Self>) {
        self.store
            .change_skill(id, Utc::now(), |skill| skill.in_use = version);
        self.changed(cx);
    }

    pub fn delete(&mut self, id: &str, cx: &mut Context<Self>) {
        self.store
            .change_skill(id, Utc::now(), |skill| skill.is_deleted = true);
        self.changed(cx);
    }

    pub fn edit(&mut self, id: &str, content: Content, cx: &mut Context<Self>) {
        self.store.edit(id, content, Utc::now());
        self.changed(cx);
    }

    pub fn refuse(&mut self, waiting: &str, cx: &mut Context<Self>) {
        self.store.finish_waiting(waiting, false, Utc::now());
        self.changed(cx);
    }

    /// Saves what was waiting, with the text as the person wants it.
    pub fn accept(&mut self, waiting: &str, content: Content, cx: &mut Context<Self>) {
        let Some(mut waiting) = self.store.waiting.get(waiting).cloned() else {
            return;
        };
        if waiting.is_done {
            return;
        }
        waiting.content = content;
        let now = Utc::now();
        if let Target::Own { path, before, .. } = &waiting.target {
            let (path, before) = (PathBuf::from(path), before.clone());
            let steps = waiting.content.steps.clone();
            let id = waiting.id.clone();
            self.change_file(
                path,
                move |text| with_steps(text, &before, &steps),
                move |this, cx| {
                    this.store.finish_waiting(&id, true, Utc::now());
                    this.changed(cx);
                },
                cx,
            );
            return;
        }
        self.store.save(&waiting, now);
        self.store.finish_waiting(&waiting.id, true, now);
        self.changed(cx);
    }

    /// Changes a skill that the person wrote, because the person asked for it.
    fn change_file(
        &mut self,
        path: PathBuf,
        change: impl FnOnce(&str) -> Result<String> + Send + 'static,
        done: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        self.problem = None;
        let fs = self.fs.clone();
        let changing = cx.background_spawn(async move {
            let text = fs.load(&path).await?;
            let changed = change(&text)?;
            fs.atomic_write(path, changed).await
        });
        cx.spawn(async move |this, cx| {
            let changed = changing.await;
            this.update(cx, |this, cx| {
                match changed {
                    Ok(()) => {
                        done(this, cx);
                        this.look_at_files_again(cx);
                    }
                    Err(error) => this.problem = Some(crate::texts::sentence(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    fn look_at_files_again(&mut self, cx: &mut Context<Self>) {
        // The list may be right already, and then reading it again gives nothing to
        // the agents.
        self.give_to_agents(cx);
        self.read_own_skills(cx);
        cx.defer(|cx| {
            if let Some(hook) = cx.try_global::<SkillsUpdatedHook>() {
                (hook.0.clone())(cx);
            }
        });
    }

    pub fn set_own_on(&mut self, path: &Path, is_on: bool, cx: &mut Context<Self>) {
        let path = path.to_path_buf();
        self.change_file(
            path.clone(),
            move |text| with_model_use(text, is_on),
            move |this, _| {
                for skill in this.own.iter_mut().filter(|skill| skill.path == path) {
                    skill.is_on = is_on;
                }
            },
            cx,
        );
    }

    pub fn edit_own(&mut self, path: &Path, before: String, steps: String, cx: &mut Context<Self>) {
        self.change_file(
            path.to_path_buf(),
            move |text| with_steps(text, &before, &steps),
            |_, _| {},
            cx,
        );
    }

    /// The steps in a file of the person, for the page.
    pub fn own_steps(&self, path: PathBuf, cx: &App) -> Task<Result<String>> {
        let fs = self.fs.clone();
        cx.background_spawn(async move {
            let text = fs.load(&path).await?;
            Ok(split_file(&text)?.1.trim().to_string())
        })
    }

    pub fn delete_own(&mut self, path: &Path, cx: &mut Context<Self>) {
        let Some(directory) = path.parent().map(Path::to_path_buf) else {
            return;
        };
        self.problem = None;
        let fs = self.fs.clone();
        let path = path.to_path_buf();
        cx.spawn(async move |this, cx| {
            let options = RemoveOptions {
                recursive: true,
                ignore_if_not_exists: true,
            };
            let trashed = fs.trash(&directory, options).await;
            this.update(cx, |this, cx| {
                match trashed {
                    Ok(_) => {
                        this.own.retain(|skill| skill.path != path);
                        this.look_at_files_again(cx);
                    }
                    Err(error) => this.problem = Some(crate::texts::sentence(&error)),
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    // Looking back at chats.

    pub fn follow(&mut self, chat: &Entity<AcpThread>, cx: &mut Context<Self>) {
        self.open_chats.push(chat.downgrade());
        cx.subscribe(chat, |this, chat, event, cx| match event {
            AcpThreadEvent::Stopped { .. } => this.chat_stopped(&chat, cx),
            AcpThreadEvent::StatusChanged => this.make_way(cx),
            _ => {}
        })
        .detach();
    }

    fn chat_stopped(&mut self, chat: &Entity<AcpThread>, cx: &mut Context<Self>) {
        let thread = chat.read(cx);
        if PcSync::runs_elsewhere(thread) || thread.project().read(cx).is_via_collab() {
            return;
        }
        let Some(captured) = chat::capture(thread, Utc::now(), cx) else {
            return;
        };
        if let Some(parent) = thread.parent_session_id() {
            if captured.read_text_from_others {
                self.read_text_from_others.insert(parent.clone());
            }
            return;
        }
        let session = thread.session_id().clone();
        // The other agents get the skills from Zed itself, which counts them there.
        if thread.connection().agent_id() == *agent::ZED_AGENT_ID {
            let mut used = chat::used_since_last_question(thread);
            used.extend(chat::slash_command_of_last_question(thread, cx));
            self.count_uses(used, captured.folders.clone(), cx);
        }
        if task_chats::is_task_chat(&session, cx) || !self.may_learn() {
            return;
        }
        // Some agents play an old chat again when it is opened.
        let is_seen = self
            .store
            .chats
            .get(&captured.link.session)
            .is_some_and(|seen| seen.questions == captured.questions);
        if is_seen {
            return;
        }
        let mut captured = captured;
        captured.read_text_from_others |= self.read_text_from_others.contains(&session);
        self.queue
            .retain(|queued| queued.link.session != captured.link.session);
        self.queue.push(captured);
        if self.queue.len() > MAX_QUEUE {
            self.queue.remove(0);
        }
        self.save_queue(cx);
    }

    fn count_uses(&mut self, used: Vec<String>, paths: Vec<PathBuf>, cx: &mut Context<Self>) {
        if used.is_empty() {
            return;
        }
        let folders = describe(paths, cx);
        cx.spawn(async move |this, cx| {
            let folders = folders.await;
            this.update(cx, |this, cx| {
                for name in used {
                    if let Some(key) = this.key_of(&name, &folders) {
                        this.count_use(&key, cx);
                    }
                }
            })
            .ok();
        })
        .detach();
    }

    /// What the use of a skill is counted for. One of the person goes first, as it
    /// does for the agent.
    fn key_of(&self, name: &str, folders: &[ProjectFolder]) -> Option<String> {
        if self.own.iter().any(|skill| skill.name == name) {
            return Some(own_key(name));
        }
        self.store
            .listed()
            .into_iter()
            .find(|skill| skill.name == name && skill.is_for(folders))
            .map(|skill| skill.in_use.clone())
    }

    fn may_learn(&self) -> bool {
        let settings = &self.store.settings;
        settings.new_skills != Permission::Off || settings.improve != Permission::Off
    }

    fn is_needed(&mut self, model: &str, cx: &App) -> bool {
        self.open_chats.retain(|chat| chat.upgrade().is_some());
        self.open_chats
            .iter()
            .filter_map(|chat| chat.upgrade())
            .any(|chat| models::is_needed_by(chat.read(cx), model, cx))
    }

    /// A chat goes first. Zed looks back again when that one is done.
    fn make_way(&mut self, cx: &mut Context<Self>) {
        if self.looking_back.is_some()
            && let Some(model) = self.model(cx)
            && self.is_needed(&model.id, cx)
        {
            self.looking_back = None;
        }
    }

    fn look(&mut self, cx: &mut Context<Self>) {
        if self.looking_back.is_some() || self.queue.is_empty() {
            return;
        }
        if !self.may_learn() {
            self.queue.clear();
            self.save_queue(cx);
            return;
        }
        let now = Utc::now();
        let Some(mut chat) = self
            .queue
            .iter()
            .find(|chat| {
                chat.stopped_at + AFTER_ANSWER <= now && !self.is_working(&chat.link.session, cx)
            })
            .cloned()
        else {
            return;
        };
        let Some(model) = self.model(cx) else {
            models::look_for_local_model(cx);
            return;
        };
        if !models::is_available(&model.id, cx) || self.is_needed(&model.id, cx) {
            return;
        }
        // An agent names a chat while it gives the first answer, or just after.
        let title = self
            .open_chats
            .iter()
            .filter_map(|open| open.upgrade())
            .find(|open| open.read(cx).session_id().0.as_ref() == chat.link.session)
            .and_then(|open| open.read(cx).title());
        if let Some(title) = title {
            chat.link.title = title.to_string();
        }
        self.look_back(chat, model, cx);
    }

    fn is_working(&self, session: &str, cx: &App) -> bool {
        self.open_chats
            .iter()
            .filter_map(|chat| chat.upgrade())
            .any(|chat| {
                let chat = chat.read(cx);
                chat.session_id().0.as_ref() == session && chat.status() == ThreadStatus::Generating
            })
    }

    fn look_back(&mut self, chat: Chat, model: ModelChoice, cx: &mut Context<Self>) {
        self.looking_back = Some(cx.spawn(async move |this, cx| {
            let result = Self::learn_from(&this, &chat, &model, cx).await;
            this.update(cx, |this, cx| {
                this.looking_back = None;
                let is_same = |queued: &Chat| {
                    queued.link.session == chat.link.session && queued.stopped_at == chat.stopped_at
                };
                match result {
                    Ok(()) => this.queue.retain(|queued| !is_same(queued)),
                    Err(error) => {
                        log::warn!("skills: could not look back at a chat: {error:#}");
                        if let Some(queued) = this.queue.iter_mut().find(|queued| is_same(queued)) {
                            queued.tries += 1;
                            queued.stopped_at = Utc::now() + AFTER_PROBLEM;
                        }
                        this.queue.retain(|queued| queued.tries < MAX_TRIES);
                    }
                }
                this.save_queue(cx);
            })
            .ok();
        }));
    }

    async fn learn_from(
        this: &WeakEntity<Self>,
        chat: &Chat,
        model: &ModelChoice,
        cx: &mut gpui::AsyncApp,
    ) -> Result<()> {
        let folders = this
            .update(cx, |_, cx| describe(chat.folders.clone(), cx))?
            .await;
        let project = (!folders.is_empty()).then(|| SkillProject {
            name: folders
                .iter()
                .map(|folder| folder.name.as_str())
                .collect::<Vec<_>>()
                .join(", "),
            folders,
        });
        let (used, files) = this.update(cx, |this, _| this.used_in(chat, project.as_ref()))?;
        let mut used = used;
        let mut own_files = Vec::new();
        for (skill, fs) in files {
            let text = cx
                .background_spawn({
                    let path = skill.path.clone();
                    async move { fs.load(&path).await }
                })
                .await;
            let Some((_, body)) = text.log_err().and_then(|text| {
                let (start, body) = split_file(&text).log_err()?;
                Some((start.to_string(), body.to_string()))
            }) else {
                continue;
            };
            used.push(UsedSkill {
                name: skill.name.clone(),
                content: Content {
                    description: skill.summary.clone(),
                    when: String::new(),
                    steps: body.trim().to_string(),
                },
            });
            own_files.push(skill);
        }
        let (prompt, known_chats) = this.update(cx, |this, _| {
            let question = this.question(chat, &used, project.as_ref());
            (learn::prompt(&question), question.known_chats)
        })?;
        let answer = models::ask(model.id.clone(), prompt, cx).await?;
        this.update(cx, |this, cx| {
            // The answer has the numbers of the chats in the prompt, and the other PC
            // can send new chats in the meantime.
            let question = Question {
                known_chats,
                ..this.question(chat, &used, project.as_ref())
            };
            let looked_back = match learn::check(&answer, &question) {
                Ok(looked_back) => looked_back,
                Err(error) => {
                    // The same model would give the same kind of answer again.
                    log::warn!("skills: the answer of the model is no use: {error:#}");
                    return;
                }
            };
            let pc = this.this_pc(cx);
            let is_changed = learn_in(
                &mut this.store,
                Lesson {
                    chat,
                    project,
                    model: model.clone(),
                    looked_back,
                    used: &used,
                    own: &own_files,
                    pc,
                },
                Utc::now(),
            );
            if is_changed {
                this.changed(cx);
            } else {
                this.write(STORE_KEY, serde_json::to_string(&this.store), cx);
                this.share(cx);
            }
        })
    }

    /// The skills that were used in a chat, and the ones for which a file has to be
    /// read first.
    fn used_in(
        &self,
        chat: &Chat,
        project: Option<&SkillProject>,
    ) -> (Vec<UsedSkill>, Vec<(OwnSkill, Arc<dyn Fs>)>) {
        let open = project.map_or(&[][..], |project| &project.folders);
        let mut used = Vec::new();
        let mut files = Vec::new();
        for skill in &self.own {
            let is_here = skill.project.is_none()
                || chat
                    .folders
                    .iter()
                    .any(|folder| skill.path.starts_with(folder));
            if is_here && chat.used.contains(&skill.name) {
                files.push((skill.clone(), self.fs.clone()));
            }
        }
        for skill in self.store.listed() {
            let is_from_this_chat = skill
                .version()
                .and_then(|version| version.chat.as_ref())
                .is_some_and(|made_in| made_in.session == chat.link.session);
            if skill.is_for(open)
                && (is_from_this_chat || chat.used.contains(&skill.name))
                && !files.iter().any(|(own, _)| own.name == skill.name)
            {
                used.push(UsedSkill {
                    name: skill.name.clone(),
                    content: skill.content(),
                });
            }
        }
        (used, files)
    }

    fn question<'a>(
        &self,
        chat: &'a Chat,
        used: &'a [UsedSkill],
        project: Option<&SkillProject>,
    ) -> Question<'a> {
        let mut known_chats: Vec<SeenChat> = self
            .store
            .chats
            .values()
            .filter(|known| known.chat.session != chat.link.session && !known.kind.is_empty())
            .cloned()
            .collect();
        known_chats.sort_by_key(|known| std::cmp::Reverse(known.changed_at));
        let open = project.map_or(&[][..], |project| &project.folders);
        let is_used = |name: &str| used.iter().any(|used| used.name == name);
        let mut other_skills: Vec<(String, String)> = self
            .own
            .iter()
            .filter(|skill| !is_used(&skill.name))
            .map(|skill| (skill.name.clone(), skill.summary.clone()))
            .collect();
        other_skills.extend(
            self.store
                .listed()
                .into_iter()
                .filter(|skill| skill.is_for(open) && !is_used(&skill.name))
                .map(|skill| (skill.name.clone(), skill.content().summary())),
        );
        other_skills.extend(
            self.store
                .open_waiting()
                .into_iter()
                .filter(|waiting| matches!(waiting.target, Target::New { .. }))
                .map(|waiting| (waiting.name.clone(), waiting.content.summary())),
        );
        other_skills.dedup();
        Question {
            chat,
            known_chats,
            used,
            other_skills,
            refused: self.store.refused(),
        }
    }
}

pub(crate) struct Lesson<'a> {
    pub chat: &'a Chat,
    pub project: Option<SkillProject>,
    pub model: ModelChoice,
    pub looked_back: LookedBack,
    pub used: &'a [UsedSkill],
    /// The ones of `used` that are files of the person or of a project.
    pub own: &'a [OwnSkill],
    pub pc: PcKind,
}

/// Saves what was learned, or keeps it for the person to decide. Returns whether
/// there is something new to show.
pub(crate) fn learn_in(store: &mut Store, lesson: Lesson, now: DateTime<Utc>) -> bool {
    let Lesson {
        chat,
        project,
        model,
        looked_back,
        used,
        own,
        pc,
    } = lesson;
    let same_kind: Vec<SeenChat> = looked_back
        .same_kind_as
        .iter()
        .filter_map(|session| store.chats.get(session).cloned())
        .collect();
    store.see_chat(
        SeenChat {
            chat: chat.link.clone(),
            kind: looked_back.kind,
            questions: chat.questions,
            project: project.clone(),
            read_text_from_others: chat.read_text_from_others,
            changed_at: now,
        },
        now,
    );
    let settings = store.settings.clone();
    let new_waiting = |name, target, content, change, cause, explanation, learned_from| Waiting {
        id: new_id(),
        name,
        target,
        reason: WaitingReason::AskFirst,
        content,
        change,
        cause,
        explanation,
        chat: chat.link.clone(),
        learned_from,
        questions: chat.questions,
        model: model.id.clone(),
        model_name: model.name.clone(),
        is_accepted: false,
        is_done: false,
        changed_at: now,
    };
    let (mut waiting, reason) = match looked_back.proposal {
        None => return false,
        Some(Proposal::New {
            name,
            content,
            asked,
        }) => {
            // Asking for it in so many words counts for more than the setting.
            if settings.new_skills == Permission::Off {
                return false;
            }
            let is_for_one_project =
                same_kind
                    .iter()
                    .all(|other| match (&other.project, &project) {
                        (Some(other), Some(project)) => other.is_same(project),
                        (None, None) => true,
                        _ => false,
                    });
            let explanation = if asked && same_kind.is_empty() {
                "You asked to remember how to do this. Agents use it from now on.".to_string()
            } else {
                format!(
                    "This is chat {} with the same kind of work. Agents use it from now on.",
                    same_kind.len() + 1
                )
            };
            let mut learned_from: Vec<_> =
                same_kind.iter().map(|other| other.chat.clone()).collect();
            learned_from.push(chat.link.clone());
            let reason = if chat.read_text_from_others
                || same_kind.iter().any(|other| other.read_text_from_others)
            {
                Some(WaitingReason::TextFromOthers)
            } else if settings.new_skills == Permission::Ask {
                Some(WaitingReason::AskFirst)
            } else {
                None
            };
            let target = Target::New {
                project: project.filter(|_| is_for_one_project),
            };
            (
                new_waiting(
                    name,
                    target,
                    content,
                    "First version".into(),
                    Cause::First,
                    explanation,
                    learned_from,
                ),
                reason,
            )
        }
        Some(Proposal::Improve {
            name,
            mut content,
            cause,
            change,
            explanation,
        }) => {
            if settings.improve == Permission::Off {
                return false;
            }
            let (target, reason) = if let Some(own) = own.iter().find(|own| own.name == name) {
                let before = used
                    .iter()
                    .find(|used| used.name == name)
                    .map(|used| used.content.clone())
                    .unwrap_or_default();
                if before.steps == content.steps {
                    return false;
                }
                content.description = before.description;
                content.when = before.when;
                (
                    Target::Own {
                        path: own.path.to_string_lossy().into_owned(),
                        pc,
                        before: before.steps,
                    },
                    Some(if chat.read_text_from_others {
                        WaitingReason::TextFromOthers
                    } else {
                        WaitingReason::ChangeToOwnSkill
                    }),
                )
            } else {
                let open = project.as_ref().map_or(&[][..], |project| &project.folders);
                let Some(skill) = store
                    .listed()
                    .into_iter()
                    .find(|skill| skill.name == name && skill.is_for(open))
                else {
                    return false;
                };
                let reason = if chat.read_text_from_others {
                    Some(WaitingReason::TextFromOthers)
                } else if skill.is_edited_by_person() {
                    Some(WaitingReason::ChangeToOwnSkill)
                } else if settings.improve == Permission::Ask {
                    Some(WaitingReason::AskFirst)
                } else {
                    None
                };
                (
                    Target::MadeByZed {
                        skill: skill.id.clone(),
                    },
                    reason,
                )
            };
            let learned_from = vec![chat.link.clone()];
            (
                new_waiting(
                    name,
                    target,
                    content,
                    change,
                    cause,
                    explanation,
                    learned_from,
                ),
                reason,
            )
        }
    };
    match reason {
        Some(reason) => {
            waiting.reason = reason;
            store.add_waiting(waiting);
        }
        None => {
            let learned: Option<Learned> = store.save(&waiting, now);
            return learned.is_some();
        }
    }
    true
}

fn skill_directory(id: &str, name: &str) -> PathBuf {
    agent_skills::learned_skills_dir().join(id).join(name)
}

/// Makes the files the same as the store. Returns whether anything changed.
async fn write_files(fs: &dyn Fs, files: Vec<(String, String, String)>) -> Result<bool> {
    let root = agent_skills::learned_skills_dir();
    let mut is_changed = false;
    let mut kept = HashSet::new();
    for (id, name, text) in files {
        let directory = skill_directory(&id, &name);
        let path = directory.join(agent_skills::SKILL_FILE_NAME);
        kept.insert(root.join(&id));
        if fs.load(&path).await.ok().as_deref() == Some(text.as_str()) {
            continue;
        }
        fs.create_dir(&directory).await?;
        fs.atomic_write(path, text).await?;
        is_changed = true;
    }
    if !fs.is_dir(&root).await {
        return Ok(is_changed);
    }
    let mut there = fs.read_dir(&root).await?;
    while let Some(path) = there.next().await {
        let path = path?;
        if !kept.contains(&path) {
            let options = RemoveOptions {
                recursive: true,
                ignore_if_not_exists: true,
            };
            fs.remove_dir(&path, options).await?;
            is_changed = true;
        }
    }
    Ok(is_changed)
}

/// The part with the name and the description, with its last line, and the text.
pub(crate) fn split_file(text: &str) -> Result<(&str, &str)> {
    let rest = text
        .strip_prefix("---")
        .context("this is not a skill file")?;
    let mut offset = text.len() - rest.len();
    for line in rest.split_inclusive('\n') {
        offset += line.len();
        if line.trim_end() == "---" {
            return Ok(text.split_at(offset));
        }
    }
    anyhow::bail!("this is not a skill file")
}

fn with_steps(text: &str, before: &str, steps: &str) -> Result<String> {
    let (start, body) = split_file(text)?;
    anyhow::ensure!(
        body.trim() == before.trim(),
        "this skill was changed in the meantime, so Zed did not touch it"
    );
    Ok(format!("{start}\n{}\n", steps.trim()))
}

/// Only changes the line for this, so that the rest stays as the person wrote it.
pub(crate) fn with_model_use(text: &str, is_on: bool) -> Result<String> {
    const KEY: &str = "disable-model-invocation:";
    let (start, body) = split_file(text)?;
    let mut lines: Vec<&str> = start
        .lines()
        .filter(|line| !line.starts_with(KEY))
        .collect();
    let off = format!("{KEY} true");
    if !is_on {
        lines.insert(lines.len().saturating_sub(1), &off);
    }
    let line_end = if start.contains("\r\n") { "\r\n" } else { "\n" };
    Ok(format!("{}{line_end}{body}", lines.join(line_end)))
}
