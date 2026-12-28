use super::*;

#[gpui::test]
async fn test_reconnect_preserves_input_through_failure_and_authentication(
    cx: &mut TestAppContext,
) {
    use std::sync::atomic::Ordering;

    init_test(cx);
    let connection = StubAgentConnection::new()
        .with_receipt_submissions(true)
        .with_supports_load_session(true);
    let (server, fail) = FlakyAgentServer::new(connection.clone());
    fail.store(false, Ordering::SeqCst);
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let previous_view = active_thread(&conversation_view, cx);
    let previous_thread = previous_view.read_with(cx, |view, _| view.thread.clone());
    let session_id = previous_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let receipt = acp_v2::PromptResponse::new("accepted").meta(acp_v2::Meta::from_iter([(
        "evidence".into(),
        json!({"opaque": [null, true]}),
    )]));
    let accepted = connection.defer_next_receipt_response();
    let submission = previous_thread.update(cx, |thread, cx| {
        thread.send(vec!["accepted input".into()], cx)
    });
    accepted.send(Ok(receipt.clone())).expect("pending receipt");
    submission.await.expect("accepted input");
    let _unknown_response = connection.defer_next_receipt_response();
    let unknown = previous_thread.update(cx, |thread, cx| {
        thread.send(vec!["uncertain input".into()], cx)
    });
    assert!(connection.take_receipt_prompt().is_some());
    let queued: Vec<acp_v2::ContentBlock> = serde_json::from_value(json!([
        {"type": "_future", "data": {"nested": [null, true]}, "_meta": {"source": "queue"}}
    ]))
    .expect("opaque queued input");
    previous_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(queued.clone(), vec![], window, cx);
        view.message_editor.update(cx, |editor, cx| {
            editor.set_text("keep this draft", window, cx);
        });
    });
    previous_thread.update(cx, |thread, cx| thread.handle_connection_lost(cx));
    cx.run_until_parked();
    assert!(unknown.await.is_err());
    drop(previous_view);

    fail.store(true, Ordering::SeqCst);
    for _ in 0..2 {
        conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
        cx.run_until_parked();
        conversation_view.read_with(cx, |view, _| {
            assert!(matches!(view.server_state, ServerState::LoadError { .. }));
            assert!(view.recovery.is_some());
            assert_eq!(view.root_session_id.as_ref(), Some(&session_id));
        });
    }
    let copy = cx
        .debug_bounds("copy-saved-agent-input")
        .expect("copy while disconnected");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    let saved: serde_json::Value = serde_json::from_str(
        &cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("saved JSON"),
    )
    .expect("recovery export");
    assert_eq!(
        saved["queued"][0],
        serde_json::to_value(&queued).expect("source")
    );
    assert_eq!(saved["draft"][0]["text"], "keep this draft");
    assert_eq!(
        saved["submissions"][0][1]["Disconnected"]["receipt"],
        serde_json::to_value(&receipt).expect("receipt evidence")
    );
    fail.store(false, Ordering::SeqCst);
    conversation_view.update(cx, |view, cx| {
        view.project
            .read(cx)
            .agent_server_store()
            .clone()
            .update(cx, |_, cx| {
                cx.emit(project::AgentServersUpdated);
            });
    });
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _| {
        assert!(matches!(view.server_state, ServerState::LoadError { .. }));
    });

    connection.set_next_load_error(anyhow!(AuthRequired::new()));
    conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _| {
        assert!(matches!(
            view.as_connected().expect("authentication gate").auth_state,
            AuthState::Unauthenticated { .. }
        ));
        assert!(view.recovery.is_some());
    });
    assert!(cx.debug_bounds("copy-saved-agent-input").is_some());
    assert!(cx.debug_bounds("saved-input-outcome-unknown").is_some());
    conversation_view.update_in(cx, |view, window, cx| view.reset(window, cx));
    cx.run_until_parked();
    let current_view = active_thread(&conversation_view, cx);
    let current_thread = current_view.read_with(cx, |view, _| view.thread.clone());
    assert_ne!(current_thread, previous_thread);
    current_thread.read_with(cx, |thread, cx| {
        assert_eq!(thread.session_id(), &session_id);
        assert!(!Rc::ptr_eq(
            thread.connection(),
            previous_thread.read(cx).connection()
        ));
        assert_eq!(thread.recoverable_submissions().count(), 0);
        assert!(thread.latest_submission_id().is_none());
    });
    conversation_view.read_with(cx, |view, _| {
            let records = &view.saved_submissions;
            assert_eq!(records.len(), 2);
            assert!(matches!(&records[0].state, acp_thread::SubmissionState::Disconnected { receipt: Some(saved) } if saved == &receipt));
            assert!(matches!(&records[1].state, acp_thread::SubmissionState::Disconnected { receipt: None }));
            assert_eq!(records[0].content.as_ref(), &["accepted input".into()]);
            assert_eq!(records[1].content.as_ref(), &["uncertain input".into()]);
        });
    for _ in 0..2 {
        current_thread.update(cx, |_, cx| cx.emit(AcpThreadEvent::ActivityConfirmedIdle));
        cx.run_until_parked();
        current_view.read_with(cx, |view, cx| {
            assert_eq!(view.message_editor.read(cx).text(cx), "keep this draft");
            assert!(view.thread_error.is_none());
            assert_eq!(view.message_queue.len(), 1);
            assert_eq!(
                serde_json::to_value(&view.message_queue.first().expect("saved queue").content)
                    .expect("queue"),
                serde_json::to_value(&queued).expect("original queue"),
            );
        });
    }
    assert!(
        connection.take_receipt_prompt().is_none(),
        "recovery must not send input"
    );
    conversation_view.read_with(cx, |view, _| assert!(view.recovery.is_none()));
    let copy = cx
        .debug_bounds("copy-saved-agent-input")
        .expect("old submissions stay copyable");
    cx.simulate_click(copy.center(), gpui::Modifiers::default());
    let after_reconnect: serde_json::Value = serde_json::from_str(
        &cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
            .expect("saved copies"),
    )
    .expect("JSON export");
    assert_eq!(after_reconnect["submissions"], saved["submissions"]);

    current_thread.update(cx, |thread, cx| {
        thread
            .upsert_user_message(
                acp_v2::UserMessage::new("accepted").content(vec!["accepted input".into()]),
                cx,
            )
            .expect("canonical history does not reconcile saved copies");
        thread.set_draft_prompt(Some(queued.clone()), cx);
    });
    current_view.update_in(cx, |view, window, cx| {
        view.message_editor.update(cx, |editor, cx| {
            editor.set_read_only(true, cx);
            editor.set_source_message(queued.clone(), window, cx);
        });
    });
    current_thread.update(cx, |thread, cx| thread.handle_connection_lost(cx));
    cx.run_until_parked();
    conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
    cx.run_until_parked();
    active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
        assert!(view.message_editor.read(cx).editor().read(cx).read_only(cx));
        assert_eq!(
            serde_json::to_value(view.thread.read(cx).draft_prompt()).expect("recovered draft"),
            serde_json::to_value(&queued).expect("original source"),
        );
        assert_eq!(view.thread.read(cx).recoverable_submissions().count(), 0);
        assert_eq!(view.message_queue.len(), 1);
    });
    conversation_view.read_with(cx, |view, _| assert_eq!(view.saved_submissions.len(), 2));
    let discard = cx
        .debug_bounds("discard-saved-agent-submissions")
        .expect("discard local copies");
    cx.simulate_click(discard.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _| assert!(view.saved_submissions.is_empty()));
    assert!(cx.debug_bounds("copy-saved-agent-input").is_none());
    active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
        assert_eq!(
            view.message_queue.len(),
            1,
            "discarding copies leaves the restored queue alone"
        );
        assert!(view.thread.read(cx).draft_prompt().is_some());
    });
    assert!(connection.take_receipt_prompt().is_none());
}

#[gpui::test]
async fn test_reset_ignores_events_from_retained_previous_owner(cx: &mut TestAppContext) {
    init_test(cx);

    for reported_activity in [false, true] {
        let connection = StubAgentConnection::new()
            .with_supports_load_session(true)
            .with_receipt_submissions(reported_activity);
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection), cx).await;
        let previous_view = active_thread(&conversation_view, cx);
        let previous_thread = previous_view.read_with(cx, |view, _| view.thread.clone());
        conversation_view.update_in(cx, |view, window, cx| view.reset(window, cx));
        cx.run_until_parked();

        let current_view = active_thread(&conversation_view, cx);
        let current_thread = current_view.read_with(cx, |view, _| view.thread.clone());
        assert_ne!(previous_thread, current_thread);
        assert_eq!(
            previous_thread.read_with(cx, |thread, _| thread.session_id().clone()),
            current_thread.read_with(cx, |thread, _| thread.session_id().clone()),
        );
        current_view.update_in(cx, |view, window, cx| {
            view.add_to_queue(vec!["queued for replacement".into()], vec![], window, cx);
            view.message_editor.update(cx, |editor, cx| {
                editor.set_text("replacement draft", window, cx);
            });
        });

        for event in [
            AcpThreadEvent::LoadError(LoadError::Other("previous owner exited".into())),
            AcpThreadEvent::ActivityConfirmedIdle,
            AcpThreadEvent::Stopped {
                activity_generation: previous_thread
                    .read_with(cx, |thread, _| thread.activity_generation()),
                activity_duration: None,
                stop_reason: Some(acp_v2::StopReason::EndTurn),
            },
        ] {
            previous_thread.update(cx, |_, cx| cx.emit(event));
            cx.run_until_parked();
            conversation_view.read_with(cx, |view, cx| {
                let current = view
                    .root_thread_view()
                    .expect("previous owner events must not replace the current connection");
                assert_eq!(current, current_view);
                assert_eq!(current.read(cx).thread, current_thread);
            });
            current_view.read_with(cx, |view, cx| {
                assert_eq!(
                    view.message_queue.len(),
                    1,
                    "previous owner events must not drain the current queue"
                );
                assert_eq!(view.message_editor.read(cx).text(cx), "replacement draft");
                assert!(view.current_submission.is_none());
            });
            assert!(
                current_thread.read_with(cx, |thread, _| thread.latest_submission_id().is_none())
            );
        }

        current_thread.update(cx, |_, cx| cx.emit(AcpThreadEvent::ActivityConfirmedIdle));
        cx.run_until_parked();
        current_view.read_with(cx, |view, _| {
            assert!(view.message_queue.is_empty());
            assert!(view.current_submission.is_some());
        });
        current_thread.update(cx, |_, cx| {
            cx.emit(AcpThreadEvent::LoadError(LoadError::Other(
                "current owner exited".into(),
            )));
        });
        cx.run_until_parked();
        conversation_view.read_with(cx, |view, _| {
            assert!(matches!(view.server_state, ServerState::LoadError { .. }));
        });
        drop(previous_view);
    }
}

#[gpui::test]
async fn test_reset_preserves_session_id_after_load_error(cx: &mut TestAppContext) {
    use crate::thread_metadata_store::{ThreadId, ThreadMetadata};
    use chrono::Utc;
    use project::{AgentId as ProjectAgentId, WorktreePaths};
    use std::sync::atomic::Ordering;

    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

    // Simulate a previous run that persisted metadata for this session.
    let resume_session_id = acp_v2::SessionId::new("persistent-session");
    let stored_title: SharedString = "Persistent chat".into();
    cx.update(|_window, cx| {
        ThreadMetadataStore::global(cx).update(cx, |store, cx| {
            store.save(
                ThreadMetadata {
                    thread_id: ThreadId::new(),
                    session_id: Some(resume_session_id.clone()),
                    agent_id: ProjectAgentId::new("Flaky"),
                    title: Some(stored_title.clone()),
                    title_override: None,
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

    let connection = StubAgentConnection::new().with_supports_load_session(true);
    let (server, fail) = FlakyAgentServer::new(connection);

    let conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(server),
                connection_store,
                Agent::Custom { id: "Flaky".into() },
                Some(ExistingSession::ById(resume_session_id.clone())),
                None,
                None,
                None,
                None,
                workspace.downgrade(),
                project.clone(),
                Some(thread_store),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();

    // The first connect() fails, so we land in LoadError.
    conversation_view.read_with(cx, |view, _cx| {
        assert!(
            matches!(view.server_state, ServerState::LoadError { .. }),
            "expected LoadError after failed initial connect"
        );
        assert_eq!(
            view.root_session_id.as_ref(),
            Some(&resume_session_id),
            "root_session_id should still hold the original id while in LoadError"
        );
    });

    // Now let the agent come online and emit AgentServersUpdated. This is
    // the moment the bug would have stomped on root_session_id.
    fail.store(false, Ordering::SeqCst);
    project.update(cx, |project, cx| {
        project
            .agent_server_store()
            .update(cx, |_store, cx| cx.emit(project::AgentServersUpdated));
    });
    cx.run_until_parked();

    // The retry should have resumed the ORIGINAL session, not created a
    // brand-new one.
    conversation_view.read_with(cx, |view, cx| {
        let connected = view
            .as_connected()
            .expect("should be Connected after flaky server comes online");
        let active_id = connected
            .active_id
            .as_ref()
            .expect("Connected state should have an active_id");
        assert_eq!(
            active_id, &resume_session_id,
            "reset() must resume the original session id, not call new_session()"
        );
        let active_thread = view
            .active_thread()
            .expect("should have an active thread view");
        let thread_session = active_thread.read(cx).thread.read(cx).session_id().clone();
        assert_eq!(
            thread_session, resume_session_id,
            "the live AcpThread should hold the resumed session id"
        );
    });
}
