use super::*;

#[gpui::test]
async fn test_pane_zoom_in_out(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    let pane = workspace.update_in(cx, |workspace, _window, _cx| {
        workspace.active_pane().clone()
    });

    // Add an item to the pane so it can be zoomed
    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(TestItem::new);
        workspace.add_item(pane.clone(), Box::new(item), None, true, true, window, cx);
    });

    // Initially not zoomed
    workspace.update_in(cx, |workspace, _window, cx| {
        assert!(!pane.read(cx).is_zoomed(), "Pane starts unzoomed");
        assert!(
            workspace.zoomed.is_none(),
            "Workspace should track no zoomed pane"
        );
        assert!(pane.read(cx).items_len() > 0, "Pane should have items");
    });

    // Zoom In
    pane.update_in(cx, |pane, window, cx| {
        pane.zoom_in(&crate::ZoomIn, window, cx);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            pane.read(cx).is_zoomed(),
            "Pane should be zoomed after ZoomIn"
        );
        assert!(
            workspace.zoomed.is_some(),
            "Workspace should track the zoomed pane"
        );
        assert!(
            pane.read(cx).focus_handle(cx).contains_focused(window, cx),
            "ZoomIn should focus the pane"
        );
    });

    // Zoom In again is a no-op
    pane.update_in(cx, |pane, window, cx| {
        pane.zoom_in(&crate::ZoomIn, window, cx);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(pane.read(cx).is_zoomed(), "Second ZoomIn keeps pane zoomed");
        assert!(
            workspace.zoomed.is_some(),
            "Workspace still tracks zoomed pane"
        );
        assert!(
            pane.read(cx).focus_handle(cx).contains_focused(window, cx),
            "Pane remains focused after repeated ZoomIn"
        );
    });

    // Zoom Out
    pane.update_in(cx, |pane, window, cx| {
        pane.zoom_out(&crate::ZoomOut, window, cx);
    });

    workspace.update_in(cx, |workspace, _window, cx| {
        assert!(
            !pane.read(cx).is_zoomed(),
            "Pane should unzoom after ZoomOut"
        );
        assert!(
            workspace.zoomed.is_none(),
            "Workspace clears zoom tracking after ZoomOut"
        );
    });

    // Zoom Out again is a no-op
    pane.update_in(cx, |pane, window, cx| {
        pane.zoom_out(&crate::ZoomOut, window, cx);
    });

    workspace.update_in(cx, |workspace, _window, cx| {
        assert!(
            !pane.read(cx).is_zoomed(),
            "Second ZoomOut keeps pane unzoomed"
        );
        assert!(
            workspace.zoomed.is_none(),
            "Workspace remains without zoomed pane"
        );
    });
}

#[gpui::test]
async fn test_toggle_editor_zoom(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    let pane_a = workspace.update_in(cx, |workspace, _window, _cx| {
        workspace.active_pane().clone()
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(TestItem::new);
        workspace.add_item(pane_a.clone(), Box::new(item), None, true, true, window, cx);
    });

    let pane_b = split_pane(cx, &workspace);
    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(TestItem::new);
        workspace.add_item(pane_b.clone(), Box::new(item), None, true, true, window, cx);
    });

    // Toggle editor zoom maximizes the active pane
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_editor_zoom(&ToggleEditorZoom, window, cx);
        assert!(workspace.is_pane_maximized());
        assert_eq!(
            workspace.maximized_pane.as_ref().and_then(|w| w.upgrade()),
            Some(pane_b.clone()),
        );
    });

    // Toggle again un-maximizes
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_editor_zoom(&ToggleEditorZoom, window, cx);
        assert!(!workspace.is_pane_maximized());
    });

    // Toggle editor zoom while zoomed: should unzoom then maximize
    pane_b.update_in(cx, |pane, window, cx| {
        pane.zoom_in(&ZoomIn, window, cx);
    });
    workspace.update_in(cx, |_workspace, _window, cx| {
        assert!(pane_b.read(cx).is_zoomed());
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_editor_zoom(&ToggleEditorZoom, window, cx);
        assert!(!pane_b.read(cx).is_zoomed());
        assert!(workspace.zoomed.is_none());
        assert!(workspace.is_pane_maximized());
    });

    // Un-maximize for next test
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_editor_zoom(&ToggleEditorZoom, window, cx);
    });

    // Maximized pane cleared when it is removed
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_editor_zoom(&ToggleEditorZoom, window, cx);
        assert!(workspace.is_pane_maximized());
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.remove_pane(pane_b.clone(), None, window, cx);
        assert!(!workspace.is_pane_maximized());
    });
}

#[gpui::test]
async fn test_zoomed_panel_without_pane_preserved_on_center_focus(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace
            .right_dock()
            .update(cx, |dock, cx| dock.set_open(true, window, cx));
        panel
    });

    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    pane.update_in(cx, |pane, window, cx| {
        let item = cx.new(TestItem::new);
        pane.add_item(Box::new(item), true, true, None, window, cx);
    });

    // Transfer focus to the panel, then zoom it. Using toggle_panel_focus
    // mirrors the real-world flow and avoids side effects from directly
    // focusing the panel while the center pane is active.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });

    panel.update_in(cx, |panel, window, cx| {
        panel.set_zoomed(true, window, cx);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(workspace.right_dock().read(cx).is_open());
        assert!(panel.is_zoomed(window, cx));
        assert!(panel.read(cx).focus_handle(cx).contains_focused(window, cx));
    });

    // Simulate a spurious pane::Event::Focus on the center pane while the
    // panel still has focus. This mirrors what happens during macOS window
    // activation: the center pane fires a focus event even though actual
    // focus remains on the dock panel.
    pane.update_in(cx, |_, _, cx| {
        cx.emit(pane::Event::Focus);
    });

    // The dock must remain open because the panel had focus at the time the
    // event was processed. Before the fix, dock_to_preserve was None for
    // panels that don't implement pane(), causing the dock to close.
    workspace.update_in(cx, |workspace, window, cx| {
        assert!(
            workspace.right_dock().read(cx).is_open(),
            "Dock should stay open when its zoomed panel (without pane()) still has focus"
        );
        assert!(panel.is_zoomed(window, cx));
    });
}
