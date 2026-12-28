use super::*;

#[gpui::test]
async fn test_toggle_all_docks(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        // Open two docks
        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);

        left_dock.update(cx, |dock, cx| dock.set_open(true, window, cx));
        right_dock.update(cx, |dock, cx| dock.set_open(true, window, cx));

        assert!(left_dock.read(cx).is_open());
        assert!(right_dock.read(cx).is_open());
    });

    workspace.update_in(cx, |workspace, window, cx| {
        // Toggle all docks - should close both
        workspace.toggle_all_docks(&ToggleAllDocks, window, cx);

        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);
        assert!(!left_dock.read(cx).is_open());
        assert!(!right_dock.read(cx).is_open());
    });

    workspace.update_in(cx, |workspace, window, cx| {
        // Toggle again - should reopen both
        workspace.toggle_all_docks(&ToggleAllDocks, window, cx);

        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);
        assert!(left_dock.read(cx).is_open());
        assert!(right_dock.read(cx).is_open());
    });
}

#[gpui::test]
async fn test_toggle_all_with_manual_close(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
    workspace.update_in(cx, |workspace, window, cx| {
        // Open two docks
        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);

        left_dock.update(cx, |dock, cx| dock.set_open(true, window, cx));
        right_dock.update(cx, |dock, cx| dock.set_open(true, window, cx));

        assert!(left_dock.read(cx).is_open());
        assert!(right_dock.read(cx).is_open());
    });

    workspace.update_in(cx, |workspace, window, cx| {
        // Close them manually
        workspace.toggle_dock(DockPosition::Left, window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);

        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);
        assert!(!left_dock.read(cx).is_open());
        assert!(!right_dock.read(cx).is_open());
    });

    workspace.update_in(cx, |workspace, window, cx| {
        // Toggle all docks - only last closed (right dock) should reopen
        workspace.toggle_all_docks(&ToggleAllDocks, window, cx);

        let left_dock = workspace.dock_at_position(DockPosition::Left);
        let right_dock = workspace.dock_at_position(DockPosition::Right);
        assert!(!left_dock.read(cx).is_open());
        assert!(right_dock.read(cx).is_open());
    });
}

#[gpui::test]
async fn test_toggle_all_docks_after_dock_move(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    // Open two docks (left and right) with one panel each
    let (left_panel, right_panel) = workspace.update_in(cx, |workspace, window, cx| {
        let left_panel = cx.new(|cx| TestPanel::new(DockPosition::Left, 100, cx));
        workspace.add_panel(left_panel.clone(), window, cx);

        let right_panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 101, cx));
        workspace.add_panel(right_panel.clone(), window, cx);

        workspace.toggle_dock(DockPosition::Left, window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);

        // Verify initial state
        assert!(
            workspace.left_dock().read(cx).is_open(),
            "Left dock should be open"
        );
        assert_eq!(
            workspace
                .left_dock()
                .read(cx)
                .visible_panel()
                .unwrap()
                .panel_id(),
            left_panel.panel_id(),
            "Left panel should be visible in left dock"
        );
        assert!(
            workspace.right_dock().read(cx).is_open(),
            "Right dock should be open"
        );
        assert_eq!(
            workspace
                .right_dock()
                .read(cx)
                .visible_panel()
                .unwrap()
                .panel_id(),
            right_panel.panel_id(),
            "Right panel should be visible in right dock"
        );
        assert!(
            !workspace.bottom_dock().read(cx).is_open(),
            "Bottom dock should be closed"
        );

        (left_panel, right_panel)
    });

    // Focus the left panel and move it to the next position (bottom dock)
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx); // Focus left panel
        assert!(
            left_panel.read(cx).focus_handle(cx).is_focused(window),
            "Left panel should be focused"
        );
    });

    cx.dispatch_action(MoveFocusedPanelToNextPosition);

    // Verify the left panel has moved to the bottom dock, and the bottom dock is now open
    workspace.update(cx, |workspace, cx| {
        assert!(
            !workspace.left_dock().read(cx).is_open(),
            "Left dock should be closed"
        );
        assert!(
            workspace.bottom_dock().read(cx).is_open(),
            "Bottom dock should now be open"
        );
        assert_eq!(
            left_panel.read(cx).position,
            DockPosition::Bottom,
            "Left panel should now be in the bottom dock"
        );
        assert_eq!(
            workspace
                .bottom_dock()
                .read(cx)
                .visible_panel()
                .unwrap()
                .panel_id(),
            left_panel.panel_id(),
            "Left panel should be the visible panel in the bottom dock"
        );
    });

    // Toggle all docks off
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_all_docks(&ToggleAllDocks, window, cx);
        assert!(
            !workspace.left_dock().read(cx).is_open(),
            "Left dock should be closed"
        );
        assert!(
            !workspace.right_dock().read(cx).is_open(),
            "Right dock should be closed"
        );
        assert!(
            !workspace.bottom_dock().read(cx).is_open(),
            "Bottom dock should be closed"
        );
    });

    // Toggle all docks back on and verify positions are restored
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_all_docks(&ToggleAllDocks, window, cx);
        assert!(
            !workspace.left_dock().read(cx).is_open(),
            "Left dock should remain closed"
        );
        assert!(
            workspace.right_dock().read(cx).is_open(),
            "Right dock should remain open"
        );
        assert!(
            workspace.bottom_dock().read(cx).is_open(),
            "Bottom dock should remain open"
        );
        assert_eq!(
            left_panel.read(cx).position,
            DockPosition::Bottom,
            "Left panel should remain in the bottom dock"
        );
        assert_eq!(
            right_panel.read(cx).position,
            DockPosition::Right,
            "Right panel should remain in the right dock"
        );
        assert_eq!(
            workspace
                .bottom_dock()
                .read(cx)
                .visible_panel()
                .unwrap()
                .panel_id(),
            left_panel.panel_id(),
            "Left panel should be the visible panel in the right dock"
        );
    });
}
