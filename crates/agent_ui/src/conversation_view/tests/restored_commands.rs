use super::*;

#[derive(Clone, Default)]
pub(super) struct RestoredAvailableCommandsConnection {
    pub(super) session_info_update: Option<acp_v1::SessionInfoUpdate>,
    pub(super) load_response: Arc<Mutex<Option<futures::channel::oneshot::Receiver<()>>>>,
}

impl AgentConnection for RestoredAvailableCommandsConnection {
    fn agent_id(&self) -> AgentId {
        AgentId::new("restored-available-commands")
    }

    fn telemetry_id(&self) -> SharedString {
        "restored-available-commands".into()
    }

    fn new_session(
        self: Rc<Self>,
        project: Entity<Project>,
        _work_dirs: PathList,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let thread = build_test_thread(
            self,
            project,
            "RestoredAvailableCommandsConnection",
            acp_v2::SessionId::new("new-session"),
            cx,
        );
        Task::ready(Ok(thread))
    }

    fn supports_load_session(&self) -> bool {
        true
    }

    fn load_session(
        self: Rc<Self>,
        session_id: acp_v2::SessionId,
        project: Entity<Project>,
        _work_dirs: PathList,
        title: Option<SharedString>,
        cx: &mut App,
    ) -> Task<gpui::Result<Entity<AcpThread>>> {
        let session_info_update = self.session_info_update.clone();
        let load_response = self.load_response.lock().take();
        let thread = build_test_thread(
            self,
            project,
            "RestoredAvailableCommandsConnection",
            session_id,
            cx,
        );

        thread
            .update(cx, |thread, cx| {
                thread.handle_session_update(
                    acp_v1::SessionUpdate::AvailableCommandsUpdate(
                        acp_v1::AvailableCommandsUpdate::new(vec![acp_v1::AvailableCommand::new(
                            "help", "Get help",
                        )]),
                    ),
                    cx,
                )
            })
            .expect("available commands update should succeed");

        thread.update(cx, |thread, cx| {
            if let Some(title) = title {
                thread.update_session_info(
                    acp_v2::SessionInfoUpdate::new().title(title.to_string()),
                    cx,
                );
            }
            if let Some(update) = session_info_update {
                thread
                    .handle_session_update(acp_v1::SessionUpdate::SessionInfoUpdate(update), cx)
                    .expect("session info update should succeed");
            }
        });

        if let Some(load_response) = load_response {
            cx.spawn(async move |_| {
                load_response.await?;
                Ok(thread)
            })
        } else {
            Task::ready(Ok(thread))
        }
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

#[gpui::test]
async fn test_restored_threads_keep_available_commands(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

    let conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(StubAgentServer::new(
                    RestoredAvailableCommandsConnection::default(),
                )),
                connection_store,
                Agent::Custom { id: "Test".into() },
                Some(ExistingSession::ById("restored-session".into())),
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

    let message_editor = message_editor(&conversation_view, cx);
    let editor = message_editor.update(cx, |message_editor, _cx| message_editor.editor().clone());
    let placeholder = editor.update(cx, |editor, cx| editor.placeholder_text(cx));

    active_thread(&conversation_view, cx).read_with(cx, |view, _cx| {
        let available_commands = view
            .session_capabilities
            .read()
            .available_commands()
            .to_vec();
        assert_eq!(available_commands.len(), 1);
        assert_eq!(available_commands[0].name(), "help");
        assert_eq!(available_commands[0].description(), "Get help");
    });

    assert_eq!(
        placeholder,
        Some("Message Test — @ to include context, / for commands".to_string())
    );

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("/help", window, cx);
    });

    let contents_result = message_editor
        .update(cx, |editor, cx| editor.contents(false, cx))
        .await;

    assert!(contents_result.is_ok());

    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _cx| view.thread.clone());
    let command_payload = json!({
        "type": "command",
        "name": "deploy",
        "description": "Updated command",
        "input": {
            "type": "_choice",
            "hint": "<not a text hint>",
            "options": ["staging", "production"],
            "_meta": { "extension": { "enabled": true } }
        },
        "_meta": { "custom": "preserved" }
    });
    let command: acp_v2::AvailableCommand =
        serde_json::from_value(command_payload.clone()).expect("valid future command input");
    thread.update(cx, |thread, cx| {
        thread.update_available_commands(vec![command], cx);
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _cx| {
        let capabilities = view.session_capabilities.read();
        assert_eq!(
            serde_json::to_value(capabilities.available_commands())
                .expect("serialize command definitions"),
            json!([command_payload])
        );
        let completions = capabilities.completion_commands();
        assert_eq!(completions.len(), 1);
        let completion = completions.first().expect("replacement command completion");
        assert_eq!(completion.name.as_ref(), "deploy");
        assert_eq!(completion.documentation.text(), "Updated command");
        assert!(!completion.requires_argument);
    });

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("/deploy", window, cx)
    });
    cx.run_until_parked();
    editor.update(cx, |editor, cx| {
        assert_eq!(editor.display_text(cx), "/deploy")
    });
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("/deploy free text", window, cx);
    });
    let (content, _) = message_editor
        .update(cx, |editor, cx| editor.contents(false, cx))
        .await
        .expect("unknown command input still permits text dispatch");
    assert_eq!(
        content,
        vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
            "/deploy free text"
        ))]
    );

    thread.update(cx, |thread, cx| {
        thread.update_available_commands(Vec::new(), cx);
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _cx| {
        let capabilities = view.session_capabilities.read();
        assert!(capabilities.available_commands().is_empty());
        assert!(capabilities.completion_commands().is_empty());
        assert!(!capabilities.has_slash_completions());
    });
    assert!(
        message_editor
            .update(cx, |editor, cx| editor.contents(false, cx))
            .await
            .is_err()
    );
}
