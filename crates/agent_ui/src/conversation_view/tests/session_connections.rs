use super::*;

#[derive(Clone)]
pub(super) struct ResumeOnlyAgentConnection;

impl AgentConnection for ResumeOnlyAgentConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("resume-only")
    }

    fn telemetry_id(&self) -> SharedString {
        "resume-only".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        _work_dirs: PathList,
        cx: &mut gpui::App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let thread = build_test_thread(
            self,
            project,
            "ResumeOnlyAgentConnection",
            acp_v2::SessionId::new("new-session"),
            cx,
        );
        Task::ready(Ok(thread))
    }

    fn supports_resume_session(&self) -> bool {
        true
    }

    fn resume_session(
        self: Rc<Self>,
        session_id: acp_v2::SessionId,
        project: Entity<Project>,
        _work_dirs: PathList,
        _title: Option<SharedString>,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let thread = build_test_thread(self, project, "ResumeOnlyAgentConnection", session_id, cx);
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

/// Simulates a model which always returns a refusal response
#[derive(Clone)]
pub(super) struct RefusalAgentConnection;

impl AgentConnection for RefusalAgentConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("refusal")
    }

    fn telemetry_id(&self) -> SharedString {
        "refusal".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut gpui::App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        Task::ready(Ok(cx.new(|cx| {
            let action_log = cx.new(|_| ActionLog::new(project.clone()));
            AcpThread::new(
                None,
                None,
                Some(work_dirs),
                self,
                project,
                action_log,
                acp_v2::SessionId::new("test"),
                watch::Receiver::constant(
                    acp_v2::PromptCapabilities::new()
                        .image(acp_v2::PromptImageCapabilities::new())
                        .audio(acp_v2::PromptAudioCapabilities::new())
                        .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
                ),
                cx,
            )
        })))
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &[]
    }

    fn authenticate(
        &self,
        _method_id: acp_v2::AuthMethodId,
        _cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        unimplemented!()
    }

    fn prompt(
        &self,
        _params: acp_v2::PromptRequest,
        _cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        Task::ready(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::Refusal)))
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        unimplemented!()
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}

#[derive(Clone)]
pub(super) struct CwdCapturingConnection {
    pub(super) captured_work_dirs: Arc<Mutex<Option<PathList>>>,
}

impl CwdCapturingConnection {
    pub(super) fn new() -> Self {
        Self {
            captured_work_dirs: Arc::new(Mutex::new(None)),
        }
    }
}

impl AgentConnection for CwdCapturingConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("cwd-capturing")
    }

    fn telemetry_id(&self) -> SharedString {
        "cwd-capturing".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut gpui::App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        *self.captured_work_dirs.lock() = Some(work_dirs.clone());
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        let thread = cx.new(|cx| {
            AcpThread::new(
                None,
                None,
                Some(work_dirs),
                self.clone(),
                project,
                action_log,
                acp_v2::SessionId::new("new-session"),
                watch::Receiver::constant(
                    acp_v2::PromptCapabilities::new()
                        .image(acp_v2::PromptImageCapabilities::new())
                        .audio(acp_v2::PromptAudioCapabilities::new())
                        .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
                ),
                cx,
            )
        });
        Task::ready(Ok(thread))
    }

    fn supports_load_session(&self) -> bool {
        true
    }

    fn load_session(
        self: Rc<Self>,
        session_id: acp_v2::SessionId,
        project: Entity<Project>,
        work_dirs: PathList,
        _title: Option<SharedString>,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        *self.captured_work_dirs.lock() = Some(work_dirs.clone());
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        let thread = cx.new(|cx| {
            AcpThread::new(
                None,
                None,
                Some(work_dirs),
                self.clone(),
                project,
                action_log,
                session_id,
                watch::Receiver::constant(
                    acp_v2::PromptCapabilities::new()
                        .image(acp_v2::PromptImageCapabilities::new())
                        .audio(acp_v2::PromptAudioCapabilities::new())
                        .embedded_context(acp_v2::PromptEmbeddedContextCapabilities::new()),
                ),
                cx,
            )
        });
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
