use super::*;

#[derive(Clone, Default)]
pub(super) struct PreloadedElicitationConnection {
    pub(super) elicitation_id: Arc<Mutex<Option<ElicitationEntryId>>>,
}

impl AgentConnection for PreloadedElicitationConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("preloaded-elicitation")
    }

    fn telemetry_id(&self) -> SharedString {
        "preloaded-elicitation".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        _work_dirs: PathList,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let session_id = acp_v2::SessionId::new("new-session");
        let thread = build_test_thread(
            self.clone(),
            project,
            "PreloadedElicitationConnection",
            session_id.clone(),
            cx,
        );
        thread.update(cx, |thread, cx| {
            thread
                .request_elicitation(
                    acp_v2::CreateElicitationRequest::new(
                        acp_v2::ElicitationFormMode::new(
                            acp_v2::ElicitationSessionScope::new(session_id),
                            acp_v2::ElicitationSchema::new().string("name", true),
                        ),
                        "Provide a name",
                    ),
                    cx,
                )
                .expect("preloaded elicitation should be accepted")
                .detach();
        });
        let elicitation_id = thread.read_with(cx, |thread, _cx| {
            thread.entries().iter().find_map(|entry| {
                if let AgentThreadEntry::Elicitation(elicitation_id) = entry {
                    Some(elicitation_id.clone())
                } else {
                    None
                }
            })
        });
        *self.elicitation_id.lock() = elicitation_id;
        Task::ready(Ok(thread))
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &[]
    }

    fn authenticate(
        &self,
        _method_id: acp_v2::AuthMethodId,
        _cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt(
        &self,
        _params: acp_v2::PromptRequest,
        _cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        Task::ready(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

pub(super) struct SessionCreationRequestElicitationServer {
    pub(super) store: Entity<ElicitationStore>,
    pub(super) response: Arc<Mutex<Option<acp_v2::ElicitationAction>>>,
}

impl AgentServer for SessionCreationRequestElicitationServer {
    fn logo(&self) -> ui::IconName {
        ui::IconName::ZedAgent
    }

    fn agent_id(&self) -> AgentId {
        "SessionCreationRequestElicitation".into()
    }

    fn connect(
        &self,
        _delegate: AgentServerDelegate,
        _project: Entity<Project>,
        _cx: &mut App,
    ) -> Task<gpui::Result<Rc<dyn AgentConnection>>> {
        let connection = SessionCreationRequestElicitationConnection {
            store: self.store.clone(),
            response: self.response.clone(),
        };
        Task::ready(Ok(Rc::new(connection)))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

struct SessionCreationRequestElicitationConnection {
    store: Entity<ElicitationStore>,
    response: Arc<Mutex<Option<acp_v2::ElicitationAction>>>,
}

impl AgentConnection for SessionCreationRequestElicitationConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("session-creation-request-elicitation")
    }

    fn telemetry_id(&self) -> SharedString {
        "session-creation-request-elicitation".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        _work_dirs: PathList,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let thread = build_test_thread(
            self.clone(),
            project,
            "SessionCreationRequestElicitationConnection",
            acp_v2::SessionId::new("session-creation-request-elicitation-session"),
            cx,
        );
        let first_response_task = self.store.update(cx, |store, cx| {
            store
                .request_elicitation(
                    acp_v2::CreateElicitationRequest::new(
                        acp_v2::ElicitationFormMode::new(
                            acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                            acp_v2::ElicitationSchema::new().string("name", true),
                        ),
                        "Provide a name",
                    ),
                    cx,
                )
                .expect("first request-scoped elicitation should be accepted")
        });
        self.store
            .update(cx, |store, cx| {
                store
                    .request_elicitation(
                        acp_v2::CreateElicitationRequest::new(
                            acp_v2::ElicitationFormMode::new(
                                acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(2)),
                                acp_v2::ElicitationSchema::new().string("account", true),
                            ),
                            "Provide an account",
                        ),
                        cx,
                    )
                    .expect("second request-scoped elicitation should be accepted")
            })
            .detach();

        let response = self.response.clone();
        cx.spawn(async move |_cx| {
            let elicitation_response = first_response_task.await;
            *response.lock() = Some(elicitation_response.action);
            Ok(thread)
        })
    }

    fn request_elicitations(&self) -> Option<Entity<ElicitationStore>> {
        Some(self.store.clone())
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &[]
    }

    fn authenticate(
        &self,
        _method_id: acp_v2::AuthMethodId,
        _cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt(
        &self,
        _params: acp_v2::PromptRequest,
        _cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        Task::ready(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

pub(super) struct ReleaseRequestElicitationServer {
    pub(super) response: Arc<Mutex<Option<acp_v2::ElicitationAction>>>,
}

impl AgentServer for ReleaseRequestElicitationServer {
    fn logo(&self) -> ui::IconName {
        ui::IconName::ZedAgent
    }

    fn agent_id(&self) -> AgentId {
        "ReleaseRequestElicitation".into()
    }

    fn connect(
        &self,
        _delegate: AgentServerDelegate,
        _project: Entity<Project>,
        cx: &mut App,
    ) -> Task<gpui::Result<Rc<dyn AgentConnection>>> {
        let connection = ReleaseRequestElicitationConnection {
            store: cx.new(|_| ElicitationStore::default()),
            response: self.response.clone(),
        };
        Task::ready(Ok(Rc::new(connection)))
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

struct ReleaseRequestElicitationConnection {
    store: Entity<ElicitationStore>,
    response: Arc<Mutex<Option<acp_v2::ElicitationAction>>>,
}

impl AgentConnection for ReleaseRequestElicitationConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("release-request-elicitation")
    }

    fn telemetry_id(&self) -> SharedString {
        "release-request-elicitation".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        _work_dirs: PathList,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let thread = build_test_thread(
            self.clone(),
            project,
            "ReleaseRequestElicitationConnection",
            acp_v2::SessionId::new("release-request-elicitation-session"),
            cx,
        );
        let response_task = self.store.update(cx, |store, cx| {
            store
                .request_elicitation(
                    acp_v2::CreateElicitationRequest::new(
                        acp_v2::ElicitationFormMode::new(
                            acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                            acp_v2::ElicitationSchema::new().string("name", true),
                        ),
                        "Provide a name",
                    ),
                    cx,
                )
                .expect("request-scoped elicitation should be accepted")
        });
        let response = self.response.clone();
        cx.spawn(async move |_cx| {
            let elicitation_response = response_task.await;
            *response.lock() = Some(elicitation_response.action);
        })
        .detach();
        Task::ready(Ok(thread))
    }

    fn request_elicitations(&self) -> Option<Entity<ElicitationStore>> {
        Some(self.store.clone())
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &[]
    }

    fn authenticate(
        &self,
        _method_id: acp_v2::AuthMethodId,
        _cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        Task::ready(Ok(()))
    }

    fn prompt(
        &self,
        _params: acp_v2::PromptRequest,
        _cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        Task::ready(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        Ok(())
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}
