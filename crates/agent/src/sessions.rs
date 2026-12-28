use super::{
    DbThread, LanguageModels, NativeAgent, NativeAgentConnection, NativeCancellation,
    NativeExecution, NativeThreadEnvironment, SkillTool, StreamingSaveKey, Thread, ThreadStore,
    ThreadsDatabase, skill_body_resolver_for_project, skills_resolver_for_project,
};
use acp_thread::{
    AcpThread, AgentSessionInfo, AgentSessionList, AgentSessionListRequest,
    AgentSessionListResponse,
};
use agent_client_protocol::v2::schema as acp_v2;
use anyhow::Result;
use futures::future::Shared;
use gpui::{App, AppContext, Context, Entity, EntityId, Subscription, Task, WeakEntity};
use language_model::LanguageModelRegistry;
use parking_lot::Mutex;
use project::Project;
use std::any::Any;
use std::rc::Rc;
use std::sync::Arc;
use util::ResultExt;
use util::path_list::PathList;

/// A thread snapshot captured for persistence. Building it clones the thread's
/// messages (cheap `Arc` clones) so the background save can serialize without
/// racing the foreground mutation of the live thread.
pub(super) struct PendingThreadSave {
    pub(super) folder_paths: PathList,
    pub(super) db_thread: Task<DbThread>,
}

/// Holds both the internal Thread and the AcpThread for a session
pub(super) struct Session {
    /// The internal thread that processes messages
    pub(super) thread: Entity<Thread>,
    /// The ACP thread that handles protocol communication
    pub(super) acp_thread: WeakEntity<acp_thread::AcpThread>,
    pub(super) execution: Option<NativeExecution>,
    pub(super) pending_cancellation: watch::Sender<()>,
    pub(super) project_id: EntityId,
    /// Latest snapshot to persist. Overwritten in place on every save request;
    /// the single save worker drains it, coalescing bursts into one write.
    pub(super) pending_save: Arc<Mutex<Option<PendingThreadSave>>>,
    pub(super) last_streaming_save_key: Option<StreamingSaveKey>,
    pub(super) last_draft_prompt_revision: Option<usize>,
    pub(super) save_wake: watch::Sender<()>,
    pub(super) save_worker: Task<Result<()>>,
    pub(super) _subscriptions: Vec<Subscription>,
}

impl Session {
    pub(super) fn draft_prompt(&self, cx: &App) -> Option<Vec<acp_v2::ContentBlock>> {
        match self.acp_thread.upgrade() {
            Some(acp_thread) => acp_thread.read(cx).draft_prompt().map(Vec::from),
            None => self.thread.read(cx).draft_prompt().map(Vec::from),
        }
    }

    pub(super) fn draft_prompt_revision(&self, cx: &App) -> Option<usize> {
        self.acp_thread
            .upgrade()
            .map(|acp_thread| acp_thread.read(cx).draft_prompt_revision())
    }

    pub(super) fn can_skip_save_while_streaming(&self, cx: &App) -> bool {
        // Streaming notifies the thread once per chunk, but `to_db` doesn't
        // include the streaming message, so those notifies have nothing new to save.
        let thread = self.thread.read(cx);
        thread.is_streaming_message()
            && self
                .last_streaming_save_key
                .as_ref()
                .is_some_and(|key| *key == thread.streaming_save_key())
            && self.last_draft_prompt_revision == self.draft_prompt_revision(cx)
    }
}

pub(super) struct PendingSession {
    pub(super) task: Shared<Task<Result<Entity<AcpThread>, Arc<anyhow::Error>>>>,
}

impl NativeAgent {
    pub(super) fn new_session(
        &mut self,
        project: Entity<Project>,
        cx: &mut Context<Self>,
    ) -> Entity<AcpThread> {
        let project_id = self.get_or_create_project_state(&project, cx);
        let project_state = &self.projects[&project_id];

        let registry = LanguageModelRegistry::read_global(cx);
        let available_count = registry.available_models(cx).count();
        log::debug!("Total available models: {}", available_count);

        let default_model = registry.default_model().and_then(|default_model| {
            self.models
                .model_from_id(&LanguageModels::model_id(&default_model))
        });
        let thread = cx.new(|cx| {
            Thread::new(
                project,
                project_state.project_context.clone(),
                project_state.context_server_registry.clone(),
                self.templates.clone(),
                default_model,
                cx,
            )
        });

        self.register_session(thread, project_id, cx)
    }

    pub(super) fn register_session(
        &mut self,
        thread_handle: Entity<Thread>,
        project_id: EntityId,
        cx: &mut Context<Self>,
    ) -> Entity<AcpThread> {
        let connection = Rc::new(NativeAgentConnection(cx.entity()));

        let thread = thread_handle.read(cx);
        let session_id = thread.id().clone();
        let parent_session_id = thread.parent_thread_id();
        let title = thread.title();
        let is_subagent = thread.is_subagent();
        // A native subagent's title is the label its parent gave it.
        let subagent_title = title.clone();
        let draft_prompt = thread.draft_prompt().map(Vec::from);
        let scroll_position = thread.ui_scroll_position();
        let token_usage = thread.latest_token_usage();
        let project = thread.project.clone();
        let action_log = thread.action_log.clone();
        let prompt_capabilities_rx = thread.prompt_capabilities_rx.clone();
        let acp_thread = cx.new(|cx| {
            let mut acp_thread = acp_thread::AcpThread::new(
                parent_session_id,
                title,
                None,
                connection,
                project.clone(),
                action_log.clone(),
                session_id.clone(),
                prompt_capabilities_rx,
                cx,
            );
            if is_subagent {
                acp_thread.set_subagent_association(acp_thread::subagents::SubagentAssociation {
                    title: subagent_title,
                    description: None,
                    can_cancel: true,
                    cwd: None,
                    additional_directories: None,
                });
            }
            acp_thread.set_draft_prompt(draft_prompt, cx);
            acp_thread.set_ui_scroll_position(scroll_position);
            acp_thread.update_token_usage(token_usage, cx);
            acp_thread
        });

        let registry = LanguageModelRegistry::read_global(cx);
        let summarization_model = registry.thread_summary_model(cx);

        let weak = cx.weak_entity();
        let weak_thread = thread_handle.downgrade();
        thread_handle.update(cx, |thread, cx| {
            thread.set_summarization_model(summarization_model, cx);
            thread.add_default_tools(
                Rc::new(NativeThreadEnvironment {
                    acp_thread: acp_thread.downgrade(),
                    thread: weak_thread,
                    agent: weak.clone(),
                }) as _,
                cx,
            );
            // The resolver closure reads `state.skills` at invocation
            // time, so skills added or removed by the SKILL.md watcher
            // after the thread is constructed are still visible to the
            // model — without this, the catalog and tool would drift out
            // of sync until the session was reopened.
            thread.add_tool(SkillTool::with_body_resolver(
                skills_resolver_for_project(weak.clone(), project_id),
                skill_body_resolver_for_project(project.clone(), self.fs.clone()),
            ));
        });

        let subscriptions = vec![
            cx.subscribe(&thread_handle, Self::handle_thread_title_updated),
            cx.subscribe(&thread_handle, Self::handle_thread_token_usage_updated),
            cx.subscribe(
                &thread_handle,
                |this, thread, _: &crate::thread::CancellationRequested, cx| {
                    this.cancel_session(thread.read(cx).id());
                },
            ),
            cx.observe(&thread_handle, move |this, thread, cx| {
                this.save_thread(thread, cx)
            }),
            cx.subscribe(&acp_thread, |_this, thread, event, cx| {
                if matches!(
                    event,
                    acp_thread::AcpThreadEvent::ToolAuthorizationRequested(_)
                        | acp_thread::AcpThreadEvent::ToolAuthorizationReceived(_)
                        | acp_thread::AcpThreadEvent::ElicitationRequested(_)
                        | acp_thread::AcpThreadEvent::ElicitationResponded(_)
                        | acp_thread::AcpThreadEvent::EntriesRemoved(_)
                ) {
                    thread.update(cx, |thread, cx| thread.sync_local_action_state(cx));
                }
            }),
            cx.observe_release(&acp_thread, {
                let session_id = session_id.clone();
                let acp_thread_id = acp_thread.entity_id();
                move |this, released_acp_thread, cx| {
                    let draft_prompt = released_acp_thread.draft_prompt().map(Vec::from);
                    this.release_session(&session_id, acp_thread_id, draft_prompt, cx);
                }
            }),
        ];

        let (save_wake, save_wake_rx) = watch::channel(());
        let pending_save: Arc<Mutex<Option<PendingThreadSave>>> = Arc::new(Mutex::new(None));
        let database_future = ThreadsDatabase::connect(cx);
        let thread_store = self.thread_store.clone();
        let save_worker = cx.spawn({
            let pending_save = pending_save.clone();
            let session_id = session_id.clone();
            async move |_this, cx| {
                Self::run_save_worker(
                    session_id,
                    save_wake_rx,
                    pending_save,
                    database_future,
                    thread_store,
                    cx,
                )
                .await
            }
        });

        self.sessions.insert(
            session_id,
            Session {
                thread: thread_handle,
                acp_thread: acp_thread.downgrade(),
                execution: None,
                pending_cancellation: watch::channel(()).0,
                project_id,
                pending_save,
                last_streaming_save_key: None,
                last_draft_prompt_revision: None,
                save_wake,
                save_worker,
                _subscriptions: subscriptions,
            },
        );

        self.update_available_commands_for_project(project_id, cx);

        acp_thread
    }

    pub(super) fn cancel_session(&mut self, session_id: &acp_v2::SessionId) {
        let Some(session) = self.sessions.get_mut(session_id) else {
            return;
        };
        if session.pending_cancellation.send(()).is_err() {
            log::debug!("No pending native submissions to cancel");
        }
        if let Some(execution) = session.execution.as_mut()
            && let Some(sender) = execution.cancellation.take()
            && sender.send(NativeCancellation::Cancelled).is_err()
        {
            log::debug!("Native execution already completed");
        }
    }
}

pub struct NativeAgentSessionList {
    pub(super) thread_store: Entity<ThreadStore>,
    updates_tx: async_channel::Sender<acp_thread::SessionListUpdate>,
    updates_rx: async_channel::Receiver<acp_thread::SessionListUpdate>,
    pub(super) _subscription: Subscription,
}

impl NativeAgentSessionList {
    pub(super) fn new(thread_store: Entity<ThreadStore>, cx: &mut App) -> Self {
        let (tx, rx) = async_channel::unbounded();
        let this_tx = tx.clone();
        let subscription = cx.observe(&thread_store, move |_, _| {
            this_tx
                .try_send(acp_thread::SessionListUpdate::Refresh)
                .ok();
        });
        Self {
            thread_store,
            updates_tx: tx,
            updates_rx: rx,
            _subscription: subscription,
        }
    }

    pub fn thread_store(&self) -> &Entity<ThreadStore> {
        &self.thread_store
    }
}

impl AgentSessionList for NativeAgentSessionList {
    fn list_sessions(
        &self,
        _request: AgentSessionListRequest,
        cx: &mut App,
    ) -> Task<Result<AgentSessionListResponse>> {
        let sessions = self
            .thread_store
            .read(cx)
            .entries()
            .map(|entry| AgentSessionInfo::from(&entry))
            .collect();
        Task::ready(Ok(AgentSessionListResponse::new(sessions)))
    }

    fn supports_delete(&self) -> bool {
        true
    }

    fn delete_session(&self, session_id: &acp_v2::SessionId, cx: &mut App) -> Task<Result<()>> {
        self.thread_store
            .update(cx, |store, cx| store.delete_thread(session_id.clone(), cx))
    }

    fn delete_sessions(&self, cx: &mut App) -> Task<Result<()>> {
        self.thread_store
            .update(cx, |store, cx| store.delete_threads(cx))
    }

    fn watch(
        &self,
        _cx: &mut App,
    ) -> Option<async_channel::Receiver<acp_thread::SessionListUpdate>> {
        Some(self.updates_rx.clone())
    }

    fn notify_refresh(&self) {
        self.updates_tx
            .try_send(acp_thread::SessionListUpdate::Refresh)
            .ok();
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

pub(super) struct NativeAgentSessionTruncate {
    pub(super) thread: Entity<Thread>,
    pub(super) acp_thread: WeakEntity<AcpThread>,
}

impl acp_thread::AgentSessionTruncate for NativeAgentSessionTruncate {
    fn run(
        &self,
        client_user_message_id: acp_thread::ClientUserMessageId,
        cx: &mut App,
    ) -> Task<Result<()>> {
        let cancellation = match self.acp_thread.update(cx, |thread, cx| thread.cancel(cx)) {
            Ok(cancellation) => cancellation,
            Err(error) => return Task::ready(Err(error)),
        };
        let thread = self.thread.clone();
        let acp_thread = self.acp_thread.clone();
        cx.spawn(async move |cx| {
            // An MCP prompt, skill, or compaction may still be preparing before
            // the model turn starts, so cancel it before truncating.
            cancellation.await?;
            let usage = thread.update(cx, |thread, cx| {
                thread.truncate(client_user_message_id, cx)?;
                anyhow::Ok(thread.latest_token_usage())
            })?;
            acp_thread
                .update(cx, |thread, cx| thread.update_token_usage(usage, cx))
                .log_err();
            Ok(())
        })
    }
}
