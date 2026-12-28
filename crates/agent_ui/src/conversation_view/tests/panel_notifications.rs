use super::*;

#[gpui::test]
async fn test_notification_when_panel_hidden(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    add_to_workspace(conversation_view.clone(), cx);

    let message_editor = message_editor(&conversation_view, cx);

    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    // Window is active (don't deactivate), but panel will be hidden
    // Note: In the test environment, the panel is not actually added to the dock,
    // so is_agent_panel_hidden will return true

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Should show notification because window is active but panel is hidden
    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification when panel is hidden"
    );
}

#[gpui::test]
async fn test_notification_still_works_when_window_inactive(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    // Deactivate window - should show notification regardless of setting
    cx.deactivate_window();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    // Should still show notification when window is inactive (existing behavior)
    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification when window is inactive"
    );
}

#[gpui::test]
async fn test_notification_when_different_conversation_is_active_in_visible_panel(
    cx: &mut TestAppContext,
) {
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

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| crate::AgentPanel::new(workspace, window, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.focus_panel::<crate::AgentPanel>(window, cx);
        panel
    });

    cx.run_until_parked();

    panel.update_in(cx, |panel, window, cx| {
        panel.open_external_thread_with_server(
            Rc::new(StubAgentServer::default_response()),
            window,
            cx,
        );
    });

    cx.run_until_parked();

    panel.read_with(cx, |panel, cx| {
        assert!(crate::AgentPanel::is_visible(&workspace, cx));
        assert!(panel.active_conversation_view().is_some());
    });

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

    panel.read_with(cx, |panel, _cx| {
        assert_ne!(
            panel
                .active_conversation_view()
                .map(|view| view.entity_id()),
            Some(conversation_view.entity_id()),
            "The visible panel should still be showing a different conversation"
        );
    });

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification when a different conversation is active in the visible panel"
    );
}

#[gpui::test]
async fn test_no_notification_when_sidebar_open_but_different_thread_focused(
    cx: &mut TestAppContext,
) {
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

    // Open the sidebar so that sidebar_open() returns true.
    multi_workspace_handle
        .update(cx, |mw, _window, cx| {
            mw.open_sidebar(cx);
        })
        .unwrap();

    cx.run_until_parked();

    assert!(
        multi_workspace_handle
            .read_with(cx, |mw, _cx| mw.sidebar_open())
            .unwrap(),
        "Sidebar should be open"
    );

    // Create a conversation view that is NOT the active one in the panel.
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

    assert!(
        cx.delivered_system_notifications().is_empty(),
        "Expected no notification when the sidebar is open, even if focused on another thread"
    );
}

#[gpui::test]
async fn test_notification_when_sidebar_open_but_thread_list_hidden(cx: &mut TestAppContext) {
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
    register_test_sidebar(false, cx);
    multi_workspace_handle
        .update(cx, |mw, _window, cx| {
            mw.open_sidebar(cx);
        })
        .unwrap();
    cx.run_until_parked();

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

    assert!(
        !cx.delivered_system_notifications().is_empty(),
        "Expected notification when the sidebar is open but the thread list is hidden"
    );
}
