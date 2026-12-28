use super::*;

#[derive(Clone, Copy)]
pub(super) enum AuthErrorSource {
    Marker,
    Sdk,
    V2,
}

/// Simulates an agent that requires authentication before a session can be
/// created. `new_session` returns `AuthRequired` until `authenticate` is
/// called with the correct method, after which sessions are created normally.
#[derive(Clone)]
pub(super) struct AuthGatedAgentConnection {
    pub(super) authenticated: Arc<Mutex<bool>>,
    pub(super) auth_status: Option<watch::Receiver<Option<acp_v2::AuthStatusResponse>>>,
    pub(super) new_session_calls: Arc<Mutex<usize>>,
    pub(super) error_source: AuthErrorSource,
    pub(super) auth_methods: Vec<acp_v2::AuthMethod>,
    pub(super) authenticate_calls: Arc<Mutex<Vec<acp_v2::AuthMethodId>>>,
    pub(super) terminal_auth_calls: Arc<Mutex<Vec<acp_v2::AuthMethodId>>>,
}

impl AuthGatedAgentConnection {
    pub(super) const AUTH_METHOD_ID: &str = "login:provider/β?scope=team";

    pub(super) const TERMINAL_AUTH_METHOD_ID: &str = "terminal:login/opaque";

    pub(super) const OTHER_AUTH_METHOD_ID: &str = "future:login/opaque";

    pub(super) fn new() -> Self {
        Self {
            authenticated: Arc::new(Mutex::new(false)),
            auth_status: None,
            new_session_calls: Default::default(),
            error_source: AuthErrorSource::Marker,
            auth_methods: vec![
                acp_v2::AuthMethod::Other(acp_v2::OtherAuthMethod::new(
                    "_future_login",
                    Self::OTHER_AUTH_METHOD_ID,
                    "Future Login",
                    agent_client_protocol::schema::IndexMap::from([
                        ("args".into(), json!(["must-not-run"])),
                        ("details".into(), json!({"nested": [1, {"preserve": true}]})),
                        ("description".into(), json!("Not supported by this client")),
                        (
                            "_meta".into(),
                            json!({
                                "terminal-auth": {
                                    "command": "must-not-run",
                                    "args": ["login"],
                                },
                            }),
                        ),
                    ]),
                )),
                acp_v2::AuthMethod::Agent(
                    acp_v2::AuthMethodAgent::new(Self::AUTH_METHOD_ID, "Test Login")
                        .description("Sign in with the test provider")
                        .meta(serde_json::Map::from_iter([(
                            "fixture".into(),
                            json!({"nested": ["retain", 7]}),
                        )])),
                ),
                acp_v2::AuthMethod::Terminal(
                    acp_v2::AuthMethodTerminal::new(
                        Self::TERMINAL_AUTH_METHOD_ID,
                        "Terminal Login",
                    )
                    .description("Sign in with the terminal"),
                ),
            ],
            authenticate_calls: Arc::new(Mutex::new(Vec::new())),
            terminal_auth_calls: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl AgentConnection for AuthGatedAgentConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("auth-gated")
    }

    fn agent_display_name(&self) -> Option<&str> {
        matches!(self.error_source, AuthErrorSource::V2).then_some("Test Login Agent")
    }

    fn protocol_version(&self) -> Option<ProtocolVersion> {
        match self.error_source {
            AuthErrorSource::Marker => None,
            AuthErrorSource::Sdk => Some(ProtocolVersion::V1),
            AuthErrorSource::V2 => Some(ProtocolVersion::V2),
        }
    }

    fn telemetry_id(&self) -> SharedString {
        "auth-gated".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut gpui::App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        *self.new_session_calls.lock() += 1;
        if !*self.authenticated.lock() {
            let error = match self.error_source {
                AuthErrorSource::Marker => {
                    anyhow!(AuthRequired::new().with_description("Sign in to continue".to_string()))
                }
                AuthErrorSource::Sdk => anyhow!(
                    agent_client_protocol::Error::new(-32000, "Sign in to continue")
                        .data(json!({"private": "auth details"}))
                )
                .context("Creating session"),
                AuthErrorSource::V2 => anyhow!(
                    acp_v2::Error::new(-32000, "Sign in to continue")
                        .data(json!({"private": "auth details"}))
                )
                .context("Creating session"),
            };
            return Task::ready(Err(error));
        }

        let session_id = acp_v2::SessionId::new("auth-gated-session");
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        Task::ready(Ok(cx.new(|cx| {
            AcpThread::new(
                None,
                None,
                Some(work_dirs),
                self,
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
        })))
    }

    fn auth_status(&self) -> Option<watch::Receiver<Option<acp_v2::AuthStatusResponse>>> {
        self.auth_status.clone()
    }

    fn auth_methods(&self) -> &[acp_v2::AuthMethod] {
        &self.auth_methods
    }

    fn terminal_auth_task(
        &self,
        method_id: &acp_v2::AuthMethodId,
        _cx: &App,
    ) -> Option<Task<Result<task::SpawnInTerminal>>> {
        self.terminal_auth_calls.lock().push(method_id.clone());
        None
    }

    fn authenticate(
        &self,
        method_id: acp_v2::AuthMethodId,
        _cx: &mut App,
    ) -> Task<gpui::Result<()>> {
        self.authenticate_calls.lock().push(method_id.clone());
        if method_id == acp_v2::AuthMethodId::new(Self::AUTH_METHOD_ID) {
            *self.authenticated.lock() = true;
            Task::ready(Ok(()))
        } else {
            Task::ready(Err(anyhow::anyhow!("Unknown auth method")))
        }
    }

    fn supports_logout(&self) -> bool {
        true
    }

    fn logout(&self, _cx: &mut App) -> Task<gpui::Result<()>> {
        *self.authenticated.lock() = false;
        Task::ready(Ok(()))
    }

    fn prompt(
        &self,
        _params: acp_v2::PromptRequest,
        _cx: &mut App,
    ) -> Task<gpui::Result<acp_v1::PromptResponse>> {
        unimplemented!()
    }

    fn cancel(&self, _session_id: &acp_v2::SessionId, _cx: &mut App) -> anyhow::Result<()> {
        unimplemented!()
    }

    fn into_any(self: Rc<Self>) -> Rc<dyn Any> {
        self
    }
}
