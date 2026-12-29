mod activity;
mod snapshot;
pub use activity::ActiveTurn;
#[cfg(test)]
mod tests;

use snapshot::outcome;
pub use snapshot::{HostStatus, PendingPermission, ThreadSnapshot, spoken_text};

use std::sync::Arc;

use acp_thread::{AcpThread, AcpThreadEvent, ThreadStatus};
use agent_client_protocol::v2::schema as acp;
use agent_settings::AgentSettings;
use anyhow::{Context as _, Result, ensure};
use collections::HashMap;
use futures::{FutureExt as _, future::Shared};
use gpui::{
    App, AppContext as _, Context, Entity, EntityId, EventEmitter, Global, Subscription, Task,
    WeakEntity,
};
use project::Project;
use settings::Settings as _;
use util::{ResultExt as _, path_list::PathList};
use uuid::Uuid;

use crate::{NativeAgent, NativeAgentConnection, NativeAgentServer, ThreadStore};

pub struct CommandFinished {
    pub thread_id: String,
    pub command_id: Uuid,
    pub status: HostStatus,
    pub error: Option<String>,
}

pub struct ThreadPublished(pub Entity<AcpThread>);

pub struct ThreadUpdated {
    pub thread_id: String,
}

pub struct PersonalHost {
    project: Entity<Project>,
    folders: PathList,
    agent: Entity<NativeAgent>,
    threads: HashMap<String, HostedThread>,
}

impl EventEmitter<ThreadUpdated> for PersonalHost {}
impl EventEmitter<ThreadPublished> for PersonalHost {}
impl EventEmitter<CommandFinished> for PersonalHost {}

struct HostedThread {
    thread: Entity<AcpThread>,
    revision: Uuid,
    command: Option<Command>,
    _subscription: Subscription,
}

struct Command {
    id: Uuid,
    submission: Option<acp_thread::SubmissionId>,
    execution: Execution,
}

enum Execution {
    Running(Shared<Task<()>>),
    Finished(HostStatus, Option<String>),
}

#[derive(Default)]
struct ProjectHosts(HashMap<EntityId, WeakEntity<PersonalHost>>);

impl Global for ProjectHosts {}

impl PersonalHost {
    pub fn new(project: Entity<Project>, cx: &mut App) -> Result<Entity<Self>> {
        ensure!(
            project.read(cx).is_local(),
            "Only local projects can be hosted"
        );
        let folders = project
            .read(cx)
            .worktree_paths(cx)
            .folder_path_list()
            .clone();
        ensure!(!folders.is_empty(), "A shared project needs a folder");
        let project_id = project.entity_id();
        if let Some(host) = Self::for_project(&project, cx) {
            host.read(cx).check_project(cx)?;
            return Ok(host);
        }
        let store = ThreadStore::try_global(cx).context("The built-in agent is not initialized")?;
        let agent = NativeAgentServer::new(project.read(cx).fs().clone(), store)
            .agent_for_project(&project, cx);
        let host = cx.new(|_| Self {
            project,
            folders,
            agent,
            threads: HashMap::default(),
        });
        let hosts = &mut cx.default_global::<ProjectHosts>().0;
        hosts.retain(|_, host| host.is_upgradable());
        hosts.insert(project_id, host.downgrade());
        Ok(host)
    }

    fn check_project(&self, cx: &App) -> Result<()> {
        let project = self.project.read(cx);
        ensure!(
            project.is_local() && *project.worktree_paths(cx).folder_path_list() == self.folders,
            "The shared project folders changed"
        );
        Ok(())
    }

    pub fn thread(&self, thread_id: &str) -> Option<Entity<AcpThread>> {
        self.threads
            .get(thread_id)
            .map(|hosted| hosted.thread.clone())
    }

    pub fn list_threads(&self, cx: &mut Context<Self>) -> Task<Result<Vec<(String, String)>>> {
        let store = self.agent.read(cx).thread_store.clone();
        let ready = store.read(cx).reload_task();
        cx.spawn(async move |host, cx| {
            ready.await;
            host.read_with(cx, |host, cx| {
                host.check_project(cx)?;
                let mut threads = collections::IndexMap::default();
                for (id, hosted) in &host.threads {
                    threads.insert(id.clone(), hosted.title(cx));
                }
                for entry in store.read(cx).entries() {
                    if entry.folder_paths == host.folders && entry.parent_session_id.is_none() {
                        threads
                            .entry(entry.id.0.to_string())
                            .or_insert_with(|| entry.title.to_string());
                    }
                }
                Ok(threads.into_iter().collect())
            })?
        })
    }

    pub fn snapshot(&self, thread_id: &str, cx: &App) -> Result<ThreadSnapshot> {
        self.snapshot_if_changed(thread_id, None, cx)?
            .context("Thread has no current revision")
    }

    pub fn snapshot_if_changed(
        &self,
        thread_id: &str,
        known_version: Option<Uuid>,
        cx: &App,
    ) -> Result<Option<ThreadSnapshot>> {
        self.check_project(cx)?;
        let hosted = self
            .threads
            .get(thread_id)
            .context("Thread is not hosted by this project")?;
        Ok((known_version != Some(hosted.revision)).then(|| hosted.snapshot(cx)))
    }

    /// Local shutdown checks must still see active work if the folder list changes.
    /// Use `list_threads` and `snapshot` for client requests.
    pub fn snapshots(&self, cx: &App) -> Vec<ThreadSnapshot> {
        self.threads
            .values()
            .map(|hosted| hosted.snapshot(cx))
            .collect()
    }

    pub(crate) fn for_project(project: &Entity<Project>, cx: &App) -> Option<Entity<Self>> {
        cx.try_global::<ProjectHosts>()?
            .0
            .get(&project.entity_id())?
            .upgrade()
    }

    pub(crate) fn agent(&self) -> &Entity<NativeAgent> {
        &self.agent
    }

    pub fn open(
        &mut self,
        thread_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> Task<Result<String>> {
        if let Err(error) = self.check_project(cx) {
            return Task::ready(Err(error));
        }
        let Some(thread_id) = thread_id else {
            let thread = self
                .agent
                .update(cx, |agent, cx| agent.new_session(self.project.clone(), cx));
            return Task::ready(self.retain(thread, cx));
        };
        if self.threads.contains_key(&thread_id) {
            return Task::ready(Ok(thread_id));
        }

        let session_id = acp::SessionId::new(Arc::<str>::from(thread_id));
        let store = self.agent.read(cx).thread_store.clone();
        let ready = store.read(cx).reload_task();
        cx.spawn(async move |host, cx| {
            ready.await;
            let load = host.update(cx, |host, cx| {
                host.check_project(cx)?;
                let matching_folders = store
                    .read(cx)
                    .thread_from_session_id(&session_id)
                    .is_some_and(|metadata| {
                        metadata.folder_paths == host.folders
                            && metadata.parent_session_id.is_none()
                    });
                ensure!(
                    matching_folders,
                    "Thread is not part of this shared project"
                );
                Ok::<_, anyhow::Error>(host.agent.update(cx, |agent, cx| {
                    agent.open_thread(session_id, host.project.clone(), cx)
                }))
            })??;
            let thread = load.await?;
            host.update(cx, |host, cx| host.retain(thread, cx))?
        })
    }

    fn retain(&mut self, thread: Entity<AcpThread>, cx: &mut Context<Self>) -> Result<String> {
        self.check_project(cx)?;
        let state = thread.read(cx);
        ensure!(
            state.project() == &self.project && state.parent_session_id().is_none(),
            "Thread is not part of this shared project"
        );
        let thread_id = state.session_id().0.to_string();
        if self.threads.contains_key(&thread_id) {
            return Ok(thread_id);
        }
        let subscription = cx.subscribe(&thread, |host, thread, event: &AcpThreadEvent, cx| {
            let state = thread.read(cx);
            let session_id = state.session_id().clone();
            if matches!(
                event,
                AcpThreadEvent::StatusChanged
                    | AcpThreadEvent::TitleUpdated
                    | AcpThreadEvent::Stopped { .. }
            ) && !state.is_draft_thread()
                && host
                    .threads
                    .get(state.session_id().0.as_ref())
                    .is_some_and(|hosted| hosted.command.is_some())
            {
                cx.emit(ThreadPublished(thread.clone()));
            }
            if matches!(
                event,
                AcpThreadEvent::NewEntry
                    | AcpThreadEvent::EntryUpdated(_)
                    | AcpThreadEvent::EntriesRemoved(_)
                    | AcpThreadEvent::StatusChanged
                    | AcpThreadEvent::Stopped { .. }
                    | AcpThreadEvent::TitleUpdated
                    | AcpThreadEvent::ToolAuthorizationRequested(_)
                    | AcpThreadEvent::ToolAuthorizationReceived(_)
                    | AcpThreadEvent::ElicitationRequested(_)
                    | AcpThreadEvent::ElicitationResponded(_)
                    | AcpThreadEvent::Error
                    | AcpThreadEvent::ConnectionLost
                    | AcpThreadEvent::Refusal
                    | AcpThreadEvent::ActivityConfirmedIdle
                    | AcpThreadEvent::SubmissionUpdated(_)
            ) {
                host.changed(session_id.0.as_ref(), cx);
            }
        });
        self.threads.insert(
            thread_id.clone(),
            HostedThread {
                thread,
                revision: Uuid::nil(),
                command: None,
                _subscription: subscription,
            },
        );
        self.changed(&thread_id, cx);
        Ok(thread_id)
    }

    fn changed(&mut self, thread_id: &str, cx: &mut Context<Self>) {
        if let Some(thread) = self.threads.get_mut(thread_id) {
            thread.revision = Uuid::new_v4();
        }
        cx.emit(ThreadUpdated {
            thread_id: thread_id.to_owned(),
        });
        cx.notify();
    }

    pub fn send(
        &mut self,
        thread_id: &str,
        command_id: Uuid,
        prompt: String,
        cx: &mut Context<Self>,
    ) -> Result<()> {
        self.check_project(cx)?;
        ensure!(
            AgentSettings::get_global(cx).enabled(cx),
            "The built-in agent is disabled"
        );
        ensure!(!prompt.trim().is_empty(), "A message is required");
        ensure!(
            !self.threads.values().any(|hosted| hosted
                .command
                .as_ref()
                .is_some_and(|command| command.id == command_id)),
            "Command already submitted"
        );
        let hosted = self
            .threads
            .get_mut(thread_id)
            .context("Thread is not hosted by this project")?;
        let state = hosted.thread.read(cx);
        // Native follow-ups interrupt the previous execution, including a pending approval.
        ensure!(
            hosted.running().is_none()
                && state.status() == ThreadStatus::Idle
                && state.pending_permission_requests().next().is_none()
                && !state.has_unsettled_submissions(),
            "Wait for the current agent turn to finish"
        );
        let content = vec![acp::ContentBlock::from(prompt.as_str())];
        state.validate_prompt_content(&content)?;
        let connection = NativeAgentConnection(self.agent.clone());
        let completion =
            connection.send_and_wait_for_completion(hosted.thread.clone(), content, cx);
        let task = cx.spawn({
            let thread_id = thread_id.to_owned();
            async move |host, cx| {
                let (status, error) = match completion.await {
                    Ok(reason) => outcome(&reason),
                    Err(error) => (HostStatus::Failed, Some(error.to_string())),
                };
                host.update(cx, |host, cx| {
                    if let Some(command) = host
                        .threads
                        .get_mut(&thread_id)
                        .and_then(|hosted| hosted.command.as_mut())
                        && command.id == command_id
                    {
                        command.execution = Execution::Finished(status, error.clone());
                    }
                    host.changed(&thread_id, cx);
                    cx.emit(CommandFinished {
                        thread_id,
                        command_id,
                        status,
                        error,
                    });
                })
                .log_err();
            }
        });
        hosted.command = Some(Command {
            id: command_id,
            submission: hosted.thread.read(cx).latest_submission_id(),
            execution: Execution::Running(task.shared()),
        });
        self.changed(thread_id, cx);
        Ok(())
    }

    pub fn stop(&self, thread_id: &str, cx: &mut Context<Self>) -> Task<Result<()>> {
        let Some(hosted) = self.threads.get(thread_id) else {
            return self.stop_local(thread_id, cx);
        };
        let cancellation = hosted.thread.update(cx, |thread, cx| thread.cancel(cx));
        let completion = hosted.running().cloned();
        cx.spawn(async move |_, _| {
            cancellation.await?;
            if let Some(completion) = completion {
                completion.await;
            }
            Ok(())
        })
    }
}

impl HostedThread {
    fn running(&self) -> Option<&Shared<Task<()>>> {
        match &self.command.as_ref()?.execution {
            Execution::Running(task) => Some(task),
            Execution::Finished(..) => None,
        }
    }
}
