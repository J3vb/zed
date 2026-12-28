use super::*;

#[gpui::test]
async fn test_panel_zoom_preserved_across_workspace_switch(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project_a = Project::test(fs.clone(), [], cx).await;
    let project_b = Project::test(fs, [], cx).await;

    let multi_workspace_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project_a.clone(), window, cx));
    cx.run_until_parked();

    multi_workspace_handle
        .update(cx, |mw, _window, cx| {
            mw.open_sidebar(cx);
        })
        .unwrap();

    let workspace_a = multi_workspace_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    let _workspace_b = multi_workspace_handle
        .update(cx, |mw, window, cx| {
            mw.test_add_workspace(project_b, window, cx)
        })
        .unwrap();

    // Switch to workspace A
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            let workspace = mw.workspaces().next().unwrap().clone();
            mw.activate(workspace, None, window, cx);
        })
        .unwrap();

    let cx = &mut VisualTestContext::from_window(multi_workspace_handle.into(), cx);

    // Add a panel to workspace A's right dock and open the dock
    let panel = workspace_a.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace
            .right_dock()
            .update(cx, |dock, cx| dock.set_open(true, window, cx));
        panel
    });

    // Focus the panel through the workspace (matching existing test pattern)
    workspace_a.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });

    // Zoom the panel
    panel.update_in(cx, |panel, window, cx| {
        panel.set_zoomed(true, window, cx);
    });

    // Verify the panel is zoomed and the dock is open
    workspace_a.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.right_dock().read(cx).is_open(),
            "dock should be open before switch"
        );
        assert!(
            panel.is_zoomed(window, cx),
            "panel should be zoomed before switch"
        );
        assert!(
            panel.read(cx).focus_handle(cx).contains_focused(window, cx),
            "panel should be focused before switch"
        );
    });

    // Switch to workspace B
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            let workspace = mw.workspaces().nth(1).unwrap().clone();
            mw.activate(workspace, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // Switch back to workspace A
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            let workspace = mw.workspaces().next().unwrap().clone();
            mw.activate(workspace, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // Verify the panel is still zoomed and the dock is still open
    workspace_a.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.right_dock().read(cx).is_open(),
            "dock should still be open after switching back"
        );
        assert!(
            panel.is_zoomed(window, cx),
            "panel should still be zoomed after switching back"
        );
    });
}

#[gpui::test]
async fn test_window_title_follows_active_workspace(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/root1"), json!({ "a.txt": "" }))
        .await;
    fs.insert_tree(path!("/root2"), json!({ "b.txt": "" }))
        .await;

    let project_a = Project::test(fs.clone(), [path!("/root1").as_ref()], cx).await;
    let project_b = Project::test(fs, [path!("/root2").as_ref()], cx).await;

    let multi_workspace_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project_a.clone(), window, cx));
    let workspace_a = multi_workspace_handle
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    let cx = &mut VisualTestContext::from_window(multi_workspace_handle.into(), cx);
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1"));

    // Activating a second workspace must update the shared window's title.
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            mw.test_add_workspace(project_b.clone(), window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root2"));

    // Switching back must update the title again, even though workspace A's
    // own computed title hasn't changed since it was last active. This is
    // the regression: the per-workspace title cache was stale relative to
    // the shared window title.
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            mw.activate(workspace_a.clone(), None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1"));
}

#[gpui::test]
async fn test_background_workspace_does_not_clobber_window_title(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/root1"), json!({ "a.txt": "" }))
        .await;
    fs.insert_tree(path!("/root2"), json!({ "b.txt": "" }))
        .await;
    fs.insert_tree(path!("/root3"), json!({ "c.txt": "" }))
        .await;

    let project_a = Project::test(fs.clone(), [path!("/root1").as_ref()], cx).await;
    let project_b = Project::test(fs.clone(), [path!("/root2").as_ref()], cx).await;

    let multi_workspace_handle =
        cx.add_window(|window, cx| MultiWorkspace::test_new(project_a.clone(), window, cx));

    let cx = &mut VisualTestContext::from_window(multi_workspace_handle.into(), cx);
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1"));

    // Switch to workspace B; workspace A becomes a background workspace whose
    // event subscriptions are still live.
    multi_workspace_handle
        .update(cx, |mw, window, cx| {
            mw.test_add_workspace(project_b.clone(), window, cx)
        })
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root2"));

    // A title-affecting change in the background workspace A must not touch
    // the shared window's title, which belongs to the active workspace B.
    project_a
        .update(cx, |project, cx| {
            project.find_or_create_worktree(path!("/root3"), true, cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root2"));
}
