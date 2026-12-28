use super::*;

#[gpui::test]
async fn test_notification_dismissed_when_sidebar_opens(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());

    cx.update(|cx| {
        cx.update_flags(true, vec!["agent-v2".to_string()]);
        agent::ThreadStore::init_global(cx);
        language_model::LanguageModelRegistry::test(cx);
        <dyn Fs>::set_global(fs.clone(), cx);
    });

    let project = Project::test(fs, [], cx).await;
    let multi_workspace_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));

    let workspace = multi_workspace_handle
        .read_with(cx, |mw, _cx| mw.workspace().clone())
        .unwrap();

    let cx = &mut VisualTestContext::from_window(multi_workspace_handle.into(), cx);
    register_test_sidebar(true, cx);

    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project.clone(), cx)));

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
                project.clone(),
                Some(thread_store),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });

    cx.run_until_parked();

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    assert_eq!(
        cx.delivered_system_notifications().len(),
        1,
        "Expected a notification while the thread is not visible"
    );

    multi_workspace_handle
        .update(cx, |mw, _window, cx| {
            mw.open_sidebar(cx);
        })
        .unwrap();

    cx.run_until_parked();

    assert_eq!(
        cx.delivered_system_notifications().len(),
        0,
        "Notification should auto-dismiss when the sidebar opens and makes the thread visible"
    );
}

#[gpui::test]
async fn test_notification_when_workspace_is_background_in_multi_workspace(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    // Enable multi-workspace feature flag and init globals needed by AgentPanel
    let fs = FakeFs::new(cx.executor());

    cx.update(|cx| {
        agent::ThreadStore::init_global(cx);
        language_model::LanguageModelRegistry::test(cx);
        <dyn Fs>::set_global(fs.clone(), cx);
    });

    let project1 = Project::test(fs.clone(), [], cx).await;

    // Create a MultiWorkspace window with one workspace
    let multi_workspace_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project1.clone(), window, cx));

    // Get workspace 1 (the initial workspace)
    let workspace1 = multi_workspace_handle
        .read_with(cx, |mw, _cx| mw.workspace().clone())
        .unwrap();

    let cx = &mut VisualTestContext::from_window(multi_workspace_handle.into(), cx);

    let panel = workspace1.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| crate::AgentPanel::new(workspace, window, cx));
        workspace.add_panel(panel.clone(), window, cx);

        // Open the dock and activate the agent panel so it's visible
        workspace.focus_panel::<crate::AgentPanel>(window, cx);
        panel
    });

    cx.run_until_parked();

    panel.update_in(cx, |panel, window, cx| {
        panel.open_external_thread_with_server(
            Rc::new(StubAgentServer::new(
                RestoredAvailableCommandsConnection::default(),
            )),
            window,
            cx,
        );
    });

    cx.run_until_parked();

    cx.read(|cx| {
        assert!(
            crate::AgentPanel::is_visible(&workspace1, cx),
            "AgentPanel should be visible in workspace1's dock"
        );
    });

    // Set up thread view in workspace 1
    let thread_store = cx.update(|_window, cx| cx.new(|cx| ThreadStore::new(cx)));
    let connection_store =
        cx.update(|_window, cx| cx.new(|cx| AgentConnectionStore::new(project1.clone(), cx)));

    let conversation_view = cx.update(|window, cx| {
        cx.new(|cx| {
            ConversationView::new(
                Rc::new(StubAgentServer::new(
                    RestoredAvailableCommandsConnection::default(),
                )),
                connection_store,
                Agent::Custom { id: "Test".into() },
                None,
                None,
                None,
                None,
                None,
                workspace1.downgrade(),
                project1.clone(),
                Some(thread_store),
                AgentThreadSource::AgentPanel,
                window,
                cx,
            )
        })
    });
    cx.run_until_parked();

    let root_session_id = conversation_view
        .read_with(cx, |view, cx| {
            view.root_thread_view()
                .map(|thread| thread.read(cx).thread.read(cx).session_id().clone())
        })
        .expect("Conversation view should have a root thread");

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    // Create a second workspace and switch to it.
    // This makes workspace1 the "background" workspace.
    let project2 = Project::test(fs, [], cx).await;
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            mw.test_add_workspace(project2, window, cx);
        })
        .unwrap();

    cx.run_until_parked();

    // Verify workspace1 is no longer the active workspace
    multi_workspace_handle
        .read_with(cx, |mw, _cx| {
            assert_ne!(mw.workspace(), &workspace1);
        })
        .unwrap();

    // Window is active, agent panel is visible in workspace1, but workspace1
    // is in the background. The notification should show because the user
    // can't actually see the agent panel.
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification when workspace is in background within MultiWorkspace"
    );

    // Also verify: clicking "View Panel" should switch to workspace1.
    cx.simulate_system_notification_response(gpui::SystemNotificationResponse {
        tag: cx.delivered_system_notifications()[0].tag.clone(),
        action_id: None,
    });

    cx.run_until_parked();

    multi_workspace_handle
        .read_with(cx, |mw, _cx| {
            assert_eq!(
                mw.workspace(),
                &workspace1,
                "Expected workspace1 to become the active workspace after accepting notification"
            );
        })
        .unwrap();

    panel.read_with(cx, |panel, cx| {
        let active_session_id = panel
            .active_agent_thread(cx)
            .map(|thread| thread.read(cx).session_id().clone());
        assert_eq!(
            active_session_id,
            Some(root_session_id),
            "Expected accepting the notification to load the notified thread in AgentPanel"
        );
    });
}

#[gpui::test]
async fn test_notification_uses_renamed_title_when_agent_cannot_set_title(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new().with_supports_set_title(false);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::SessionInfoUpdate(
        acp_v1::SessionInfoUpdate::new().title("Agent Title"),
    )]);
    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let first_notification = cx
        .delivered_system_notifications()
        .into_iter()
        .next()
        .expect("Expected a notification for the first turn");
    let first_notification_title = first_notification.title;
    assert_eq!(first_notification_title.as_ref(), "Agent Title");
    conversation_view.update(cx, |view, cx| {
        view.dismiss_notifications(cx);
    });
    cx.run_until_parked();

    let title_editor =
        active_thread(&conversation_view, cx).read_with(cx, |view, _cx| view.title_editor.clone());
    cx.focus(&title_editor);
    cx.dispatch_action(editor::actions::SelectAll);
    cx.simulate_input("Renamed Title");
    cx.run_until_parked();

    let thread_id = conversation_view.read_with(cx, |view, _cx| view.thread_id);
    let title_override = cx.read(|cx| {
        ThreadMetadataStore::global(cx)
            .read(cx)
            .entry(thread_id)
            .and_then(|metadata| metadata.title_override.clone())
    });
    assert_eq!(
        title_override,
        Some("Renamed Title".into()),
        "The rename should be persisted as a title override"
    );

    let thread =
        active_thread(&conversation_view, cx).read_with(cx, |view, _cx| view.thread.clone());
    thread.read_with(cx, |thread, _cx| {
        assert_eq!(
            thread.title(),
            Some("Agent Title".into()),
            "The agent can't be told about the rename, so its thread keeps the agent's title"
        );
    });

    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Done".into()),
    )]);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Next", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    let notification_title = cx
        .delivered_system_notifications()
        .into_iter()
        .next()
        .expect("Expected a notification for the second turn")
        .title;
    assert_eq!(notification_title.as_ref(), "Renamed Title");
}
