use super::*;

pub(super) async fn run_until_first_tool_call(
    thread: &Entity<AcpThread>,
    cx: &mut TestAppContext,
) -> usize {
    let (mut tx, mut rx) = mpsc::channel::<usize>(1);

    let subscription = cx.update(|cx| {
        cx.subscribe(thread, move |thread, _, cx| {
            for (ix, entry) in thread.read(cx).entries.iter().enumerate() {
                if matches!(entry, AgentThreadEntry::ToolCall(_)) {
                    return tx.try_send(ix).unwrap();
                }
            }
        })
    });

    select! {
        _ = futures::FutureExt::fuse(cx.background_executor.timer(Duration::from_secs(10))) => {
            panic!("Timeout waiting for tool call")
        }
        ix = rx.next().fuse() => {
            drop(subscription);
            ix.unwrap()
        }
    }
}

#[derive(Clone, Default)]
pub(super) struct FakeAgentConnection {
    auth_methods: Vec<acp_v2::AuthMethod>,
    supports_truncate: bool,
    pub(super) sessions: Arc<parking_lot::Mutex<HashMap<acp_v2::SessionId, WeakEntity<AcpThread>>>>,
    pub(super) set_title_calls: Rc<RefCell<Vec<SharedString>>>,
    pub(super) on_user_message: Option<
        Rc<
            dyn Fn(
                    acp_v2::PromptRequest,
                    WeakEntity<AcpThread>,
                    AsyncApp,
                ) -> LocalBoxFuture<'static, Result<acp_v1::PromptResponse>>
                + 'static,
        >,
    >,
}

impl FakeAgentConnection {
    pub(super) fn new() -> Self {
        Self {
            auth_methods: Vec::new(),
            supports_truncate: true,
            on_user_message: None,
            sessions: Arc::default(),
            set_title_calls: Default::default(),
        }
    }

    pub(super) fn without_truncate_support(mut self) -> Self {
        self.supports_truncate = false;
        self
    }

    #[expect(unused)]
    fn with_auth_methods(mut self, auth_methods: Vec<acp_v2::AuthMethod>) -> Self {
        self.auth_methods = auth_methods;
        self
    }

    pub(super) fn on_user_message(
        mut self,
        handler: impl Fn(
            acp_v2::PromptRequest,
            WeakEntity<AcpThread>,
            AsyncApp,
        ) -> LocalBoxFuture<'static, Result<acp_v1::PromptResponse>>
        + 'static,
    ) -> Self {
        self.on_user_message.replace(Rc::new(handler));
        self
    }
}

impl AgentConnection for FakeAgentConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("fake")
    }

    fn telemetry_id(&self) -> SharedString {
        "fake".into()
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &self.auth_methods
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let session_id = acp_v2::SessionId::new(
            rand::rng()
                .sample_iter(&distr::Alphanumeric)
                .take(7)
                .map(char::from)
                .collect::<String>(),
        );
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        let thread = cx.new(|cx| {
            AcpThread::new(
                None,
                None,
                Some(work_dirs),
                self.clone(),
                project,
                action_log,
                session_id.clone(),
                watch::Receiver::constant(
                    acp_v2::PromptCapabilities::new()
                        .image(acp_v2::PromptImageCapabilities::new())
                        .audio(acp_v2::PromptAudioCapabilities::new())
                        .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
                ),
                cx,
            )
        });
        self.sessions.lock().insert(session_id, thread.downgrade());
        Task::ready(Ok(thread))
    }

    fn authenticate(&self, method: acp_v2::AuthMethodId, _cx: &mut App) -> Task<gpui::Result<()>> {
        if self
            .auth_methods()
            .iter()
            .any(|candidate| candidate.method_id() == &method)
        {
            Task::ready(Ok(()))
        } else {
            Task::ready(Err(anyhow!("Invalid Auth Method")))
        }
    }

    fn prompt(
        &self,
        params: acp_v2::PromptRequest,
        cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        let sessions = self.sessions.lock();
        let thread = sessions.get(&params.session_id).unwrap();
        if let Some(handler) = &self.on_user_message {
            let handler = handler.clone();
            let thread = thread.clone();
            cx.spawn(async move |cx| handler(params, thread, cx.clone()).await)
        } else {
            Task::ready(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        }
    }

    fn client_user_message_ids(
        &self,
        _cx: &App,
    ) -> Option<Rc<dyn AgentSessionClientUserMessageIds>> {
        self.supports_truncate.then(|| {
            Rc::new(FakeAgentSessionClientUserMessageIds {
                connection: self.clone(),
            }) as Rc<dyn AgentSessionClientUserMessageIds>
        })
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn truncate(
        &self,
        session_id: &acp_v2::SessionId,
        _cx: &App,
    ) -> Option<Rc<dyn AgentSessionTruncate>> {
        self.supports_truncate.then(|| {
            Rc::new(FakeAgentSessionEditor {
                _session_id: session_id.clone(),
            }) as Rc<dyn AgentSessionTruncate>
        })
    }

    fn set_title(
        &self,
        _session_id: &acp_v2::SessionId,
        title: SharedString,
        _cx: &mut App,
    ) -> Option<Task<Result<SharedString>>> {
        self.set_title_calls.borrow_mut().push(title.clone());
        Some(Task::ready(Ok(title)))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

struct FakeAgentSessionEditor {
    _session_id: acp_v2::SessionId,
}

impl AgentSessionTruncate for FakeAgentSessionEditor {
    fn run(&self, _client_user_message_id: ClientUserMessageId, _cx: &mut App) -> Task<Result<()>> {
        Task::ready(Ok(()))
    }
}

struct FakeAgentSessionClientUserMessageIds {
    connection: FakeAgentConnection,
}

impl AgentSessionClientUserMessageIds for FakeAgentSessionClientUserMessageIds {
    fn prompt(
        &self,
        _client_user_message_id: ClientUserMessageId,
        params: acp_v2::PromptRequest,
        cx: &mut App,
    ) -> Task<Result<acp_v1::PromptResponse>> {
        self.connection.prompt(params, cx)
    }
}
