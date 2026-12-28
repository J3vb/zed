use super::*;

#[gpui::test]
async fn test_close_all_sessions_skips_when_unsupported(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

    // StubAgentConnection defaults to supports_close_session() -> false
    let conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(StubAgentServer::default_response()),
                connection_store,
                Agent::Custom { id: "Test".into() },
                None,
                None,
                None,
                None,
                None,
                workspace.downgrade(),
                project,
                Some(thread_store),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });

    cx.run_until_parked();

    conversation_view.read_with(cx, |view, _cx| {
        let connected = view.as_connected().expect("Should be connected");
        assert!(
            !connected.threads.is_empty(),
            "There should be at least one thread"
        );
        assert!(
            !connected.connection.supports_close_session(),
            "StubAgentConnection should not support close"
        );
    });

    conversation_view
        .update(cx, |view, cx| {
            view.as_connected()
                .expect("Should be connected")
                .close_all_sessions(cx)
        })
        .await
        .expect("unsupported batch close is a no-op");
}

#[gpui::test]
async fn test_close_all_sessions_calls_close_when_supported(cx: &mut TestAppContext) {
    init_test(cx);

    for replace_state in [false, true] {
        let connection = CloseCapableConnection::new();
        assert!(connection.should_close_sessions_on_release());
        let calls = connection.closed_sessions.clone();
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection), cx).await;
        let expected = conversation_view.read_with(cx, |view, _| {
            view.as_connected().expect("connected").threads.len()
        });
        assert!(expected > 0);
        conversation_view
            .update(cx, |view, cx| {
                view.as_connected()
                    .expect("connected")
                    .close_all_sessions(cx)
            })
            .await
            .expect("explicit close");
        assert_eq!(calls.lock().len(), expected);
        calls.lock().clear();
        if replace_state {
            conversation_view.update(cx, |view, cx| {
                view.set_server_state(
                    ServerState::LoadError {
                        error: LoadError::Other("replacement".into()),
                    },
                    cx,
                )
            });
        } else {
            drop(conversation_view);
        }
        cx.update(|_, _| ());
        cx.run_until_parked();
        assert_eq!(
            calls.lock().len(),
            expected,
            "default automatic cleanup is preserved"
        );
    }
}

#[gpui::test]
async fn test_release_policy_does_not_disable_explicit_close(cx: &mut TestAppContext) {
    init_test(cx);
    for replace_state in [false, true] {
        let connection = StubAgentConnection::new()
            .with_supports_close_session(true)
            .with_close_sessions_on_release(false);
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
        conversation_view.read_with(cx, |view, _| {
            let connection = &view.as_connected().expect("connected").connection;
            assert!(connection.supports_close_session());
            assert!(!connection.should_close_sessions_on_release());
        });
        conversation_view
            .update(cx, |view, cx| {
                view.as_connected()
                    .expect("connected")
                    .close_all_sessions(cx)
            })
            .await
            .expect("explicit close remains available");
        assert_eq!(connection.take_close_session_calls().len(), 1);
        if replace_state {
            conversation_view.update(cx, |view, cx| {
                view.set_server_state(
                    ServerState::LoadError {
                        error: LoadError::Other("replacement".into()),
                    },
                    cx,
                )
            });
        } else {
            drop(conversation_view);
        }
        cx.update(|_, _| ());
        cx.run_until_parked();
        assert!(
            connection.take_close_session_calls().is_empty(),
            "release must not terminate autonomous work"
        );
    }
}

#[gpui::test]
async fn test_close_all_sessions_waits_for_all_results_and_preserves_failures(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let connection = StubAgentConnection::new()
        .with_supports_close_session(true)
        .with_close_sessions_on_release(false);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    let second = conversation_view
        .update(cx, |view, cx| {
            Rc::new(connection.clone()).new_session(
                view.project.clone(),
                view.project.read(cx).default_path_list(cx),
                cx,
            )
        })
        .await
        .expect("second session");
    conversation_view.update_in(cx, |view, window, cx| {
        let session_id = second.read(cx).session_id().clone();
        let conversation = view.as_connected().expect("connected").conversation.clone();
        conversation.update(cx, |conversation, cx| {
            conversation.register_thread(second.clone(), cx)
        });
        let thread_view = view.new_thread_view(second, conversation, false, None, window, cx);
        view.as_connected_mut()
            .expect("connected")
            .threads
            .insert(session_id, thread_view);
    });
    let first_response = connection.defer_next_close_response();
    let second_response = connection.defer_next_close_response();
    let mut closing = conversation_view.update(cx, |view, cx| {
        view.as_connected()
            .expect("connected")
            .close_all_sessions(cx)
    });
    let calls = connection.take_close_session_calls();
    let [first_id, second_id] = calls.as_slice() else {
        panic!("both closes must be initiated before a replacement can load")
    };
    drop(conversation_view);
    cx.update(|_, _| ());
    cx.run_until_parked();
    let first_error = agent_client_protocol::Error::new(-32042, "First close failed")
        .data(serde_json::json!({"retain": [null, 7]}));
    first_response
        .send(Err(first_error.clone().into()))
        .expect("first response");
    cx.run_until_parked();
    assert!(
        (&mut closing).now_or_never().is_none(),
        "one failure must not abandon the other close"
    );
    second_response
        .send(Err(anyhow!("Second close failed")))
        .expect("second response");
    let error = closing.await.expect_err("all failures must be returned");
    let failures = &error
        .downcast_ref::<SessionCloseErrors>()
        .expect("batch failures")
        .failures;
    assert_eq!(failures.len(), 2);
    assert!(failures.iter().any(|(id, error)| id == first_id
        && error.downcast_ref::<agent_client_protocol::Error>() == Some(&first_error)));
    assert!(
        failures
            .iter()
            .any(|(id, error)| id == second_id && error.to_string() == "Second close failed")
    );
    let message = error.to_string();
    assert!(message.contains(first_id.0.as_ref()) && message.contains(second_id.0.as_ref()));
    assert!(message.contains("First close failed") && message.contains("Second close failed"));
}

#[gpui::test]
async fn test_close_session_returns_error_when_unsupported(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    cx.run_until_parked();

    let result = conversation_view
        .update(cx, |view, cx| {
            let connected = view.as_connected().expect("Should be connected");
            assert!(
                !connected.connection.supports_close_session(),
                "StubAgentConnection should not support close"
            );
            let thread_view = connected
                .threads
                .values()
                .next()
                .expect("Should have at least one thread");
            let session_id = thread_view.read(cx).thread.read(cx).session_id().clone();
            connected.connection.clone().close_session(&session_id, cx)
        })
        .await;

    assert!(
        result.is_err(),
        "close_session should return an error when close is not supported"
    );
    assert!(
        result.unwrap_err().to_string().contains("not supported"),
        "Error message should indicate that closing is not supported"
    );
}

#[derive(Clone)]
struct CloseCapableConnection {
    closed_sessions: Arc<Mutex<Vec<acp_v2::SessionId>>>,
}

impl CloseCapableConnection {
    pub(super) fn new() -> Self {
        Self {
            closed_sessions: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl AgentConnection for CloseCapableConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("close-capable")
    }

    fn telemetry_id(&self) -> SharedString {
        "close-capable".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        work_dirs: PathList,
        cx: &mut gpui::App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        let thread = cx.new(|cx| {
            AcpThread::new(
                None,
                Some("CloseCapableConnection".into()),
                Some(work_dirs),
                self,
                project,
                action_log,
                acp_v2::SessionId::new("close-capable-session"),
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

    fn supports_close_session(&self) -> bool {
        true
    }

    fn close_session(
        self: Rc<Self>,
        session_id: &acp_v2::SessionId,
        _cx: &mut App,
    ) -> Task<Result<()>> {
        self.closed_sessions.lock().push(session_id.clone());
        Task::ready(Ok(()))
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
