use super::*;

#[gpui::test]
async fn test_acp_server_exit_transitions_conversation_to_load_error_without_panic(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let server = FakeAcpAgentServer::new();
    let close_session_count = server.close_session_count();
    let (conversation_view, cx) = setup_conversation_view(server.clone(), cx).await;

    cx.run_until_parked();

    server.simulate_server_exit();
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, _cx| {
        assert!(
            matches!(view.server_state, ServerState::LoadError { .. }),
            "Conversation should transition to LoadError when an ACP thread exits"
        );
    });

    release_dropped_entities(cx);
    assert_eq!(
        close_session_count.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "dropping the thread views after a thread exit should close the ACP session"
    );
}

#[gpui::test]
async fn test_thread_view_seeds_existing_elicitation_form_state(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = PreloadedElicitationConnection::default();
    let elicitation_id = connection.elicitation_id.clone();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;

    let elicitation_id = elicitation_id
        .lock()
        .clone()
        .expect("connection should preload an elicitation");
    let active_thread = active_thread(&conversation_view, cx);
    active_thread.read_with(cx, |thread, _cx| {
        assert!(
            thread.has_elicitation_form_state(&elicitation_id),
            "pending form elicitations that predate ThreadView construction should be usable"
        );
    });
}

#[gpui::test]
async fn test_resume_without_history_adds_notice(cx: &mut TestAppContext) {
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
                Rc::new(StubAgentServer::new(ResumeOnlyAgentConnection)),
                connection_store,
                Agent::Custom { id: "Test".into() },
                Some(ExistingSession::ById("resume-session".into())),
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

    conversation_view.read_with(cx, |view, cx| {
        let state = view.active_thread().unwrap();
        assert!(state.read(cx).history_unavailable);
        assert_eq!(state.read(cx).list_state.item_count(), 0);
    });
}

#[gpui::test]
async fn test_restored_title_uses_updates_received_before_load_completes(cx: &mut TestAppContext) {
    use crate::thread_metadata_store::ThreadMetadata;
    use chrono::Utc;
    use project::WorktreePaths;

    init_test(cx);
    for (index, (title, title_override)) in [
        (None, None),
        (Some("Current agent title"), None),
        (None, Some("User title")),
    ]
    .into_iter()
    .enumerate()
    {
        let fs = FakeFs::new(cx.executor());
        let project = Project::test(fs, [], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());
        let thread_id = ThreadId::new();
        let session_id = acp_v2::SessionId::new(format!("early-title-{index}"));
        cx.update(|_, cx| {
            ThreadMetadataStore::global(cx).update(cx, |store, cx| {
                store.save(
                    ThreadMetadata {
                        thread_id,
                        session_id: Some(session_id.clone()),
                        agent_id: AgentId::new("Test"),
                        title: Some("Old cached title".into()),
                        title_override: title_override.map(SharedString::from),
                        updated_at: Utc::now(),
                        created_at: Some(Utc::now()),
                        interacted_at: None,
                        worktree_paths: WorktreePaths::from_folder_paths(&PathList::default()),
                        remote_connection: None,
                        archived: false,
                    },
                    cx,
                );
            });
        });

        let (finish_load, load_response) = futures::channel::oneshot::channel();
        let load_response = Arc::new(Mutex::new(Some(load_response)));
        let connection = RestoredAvailableCommandsConnection {
            session_info_update: Some(
                acp_v1::SessionInfoUpdate::new().title(title.map(str::to_owned)),
            ),
            load_response: load_response.clone(),
        };
        let thread_store = cx.update(|_, cx| cx.new(|cx| ThreadStore::new(cx)));
        let connection_store =
            cx.update(|_, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));
        let conversation_view = cx.update(|window, cx| {
            cx.new(|cx| {
                ConversationView::new(
                    Rc::new(StubAgentServer::new(connection)),
                    connection_store,
                    Agent::Custom { id: "Test".into() },
                    Some(ExistingSession::ById(session_id)),
                    Some(thread_id),
                    None,
                    Some("Old cached title".into()),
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
        add_to_workspace(conversation_view.clone(), cx);
        cx.run_until_parked();
        assert!(
            load_response.lock().is_none(),
            "load operation should have started"
        );
        conversation_view.read_with(cx, |view, _| {
            assert!(view.is_loading());
            assert!(view.root_thread_view().is_none());
        });
        cx.read(|cx| {
            assert_eq!(
                ThreadMetadataStore::global(cx)
                    .read(cx)
                    .entry(thread_id)
                    .expect("cached metadata")
                    .title
                    .as_deref(),
                Some("Old cached title")
            );
        });

        finish_load.send(()).expect("load should still be pending");
        cx.run_until_parked();
        let active = active_thread(&conversation_view, cx);
        active.read_with(cx, |view, cx| {
            assert_eq!(view.thread.read(cx).title().as_deref(), title);
            assert_eq!(
                view.title_editor.read(cx).text(cx),
                title_override.or(title).unwrap_or(DEFAULT_THREAD_TITLE)
            );
        });
        cx.read(|cx| {
            let store = ThreadMetadataStore::global(cx);
            let metadata = store.read(cx).entry(thread_id).expect("live metadata");
            assert_eq!(metadata.title.as_deref(), title);
            assert_eq!(metadata.title_override.as_deref(), title_override);
        });
    }
}

#[gpui::test]
async fn test_resume_thread_uses_session_cwd_when_inside_project(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/project",
        json!({
            "subdir": {
                "file.txt": "hello"
            }
        }),
    )
    .await;
    let project = Project::test(fs, [Path::new("/project")], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let connection = CwdCapturingConnection::new();
    let captured_cwd = connection.captured_work_dirs.clone();

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

    let _conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(StubAgentServer::new(connection)),
                connection_store,
                Agent::Custom { id: "Test".into() },
                Some(ExistingSession::ById("session-1".into())),
                None,
                Some(PathList::new(&[PathBuf::from("/project/subdir")])),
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

    assert_eq!(
        captured_cwd.lock().as_ref().unwrap(),
        &PathList::new(&[Path::new("/project/subdir")]),
        "Should use session cwd when it's inside the project"
    );
}

#[gpui::test]
async fn test_refusal_handling(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(RefusalAgentConnection), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Do something harmful", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Check that the refusal error is set
    conversation_view.read_with(cx, |thread_view, cx| {
        let state = thread_view.active_thread().unwrap();
        assert!(
            matches!(state.read(cx).thread_error, Some(ThreadError::Refusal)),
            "Expected refusal error to be set"
        );
    });
}

#[gpui::test]
async fn test_connect_failure_transitions_to_load_error(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) = setup_conversation_view(FailingAgentServer, cx).await;

    conversation_view.read_with(cx, |view, cx| {
        let title = view.title(cx);
        assert_eq!(
            title.as_ref(),
            "Error Loading Codex CLI",
            "Tab title should show the agent name with an error prefix"
        );
        match &view.server_state {
            ServerState::LoadError {
                error: LoadError::Other(msg),
                ..
            } => {
                assert!(
                    msg.contains("Invalid gzip header"),
                    "Error callout should contain the underlying extraction error, got: {msg}"
                );
            }
            other => panic!(
                "Expected LoadError::Other, got: {}",
                match other {
                    ServerState::Loading { .. } => "Loading (stuck!)",
                    ServerState::LoadError { .. } => "LoadError (wrong variant)",
                    ServerState::Connected(_) => "Connected",
                }
            ),
        }
    });
}

#[gpui::test]
async fn test_retry_keeps_the_connection_of_an_active_session(cx: &mut TestAppContext) {
    use std::sync::atomic::Ordering;

    init_test(cx);
    let connection = StubAgentConnection::new()
        .with_supports_load_session(true)
        .with_interrupted_sessions(true);
    let (server, fail) = FlakyAgentServer::new(connection.clone());
    fail.store(false, Ordering::SeqCst);
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    // Only a new connection fails from here on.
    fail.store(true, Ordering::SeqCst);

    connection.set_next_load_error(anyhow!("resume failed"));
    conversation_view.update_in(cx, |view, window, cx| view.reset(window, cx));
    cx.run_until_parked();
    conversation_view.update_in(cx, |view, window, cx| {
        assert!(matches!(view.server_state, ServerState::LoadError { .. }));
        view.retry_load(window, cx);
    });
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _| assert!(view.as_connected().is_some()));
}
