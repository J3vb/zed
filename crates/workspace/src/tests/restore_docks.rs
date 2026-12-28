use super::*;

#[gpui::test]
async fn test_serialized_dock_state_not_replayed_over_manual_panel_changes(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.restore_serialized_state(
                DockData {
                    visible: true,
                    active_panel: Some(SecondTestPanel::persistent_name().to_string()),
                    zoom: false,
                },
                window,
                cx,
            );
        });
    });

    let first_panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Bottom, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        panel
    });
    let second_panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(panel.clone(), window, cx);
        panel
    });
    workspace.read_with(cx, |workspace, cx| {
        let dock = workspace.bottom_dock().read(cx);
        assert!(dock.is_open());
        assert_eq!(
            dock.active_panel().map(|panel| panel.panel_id()),
            Some(second_panel.entity_id()),
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace
                .bottom_dock()
                .read(cx)
                .active_panel()
                .map(|panel| panel.panel_id()),
            Some(first_panel.entity_id()),
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Bottom, 300, cx));
        workspace.add_panel(panel, window, cx);
    });
    workspace.read_with(cx, |workspace, cx| {
        let dock = workspace.bottom_dock().read(cx);
        assert!(dock.is_open());
        assert_eq!(
            dock.active_panel().map(|panel| panel.panel_id()),
            Some(first_panel.entity_id()),
        );
    });
}

#[gpui::test]
async fn test_closed_dock_not_reopened_by_late_serialized_panel(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.restore_serialized_state(
                DockData {
                    visible: true,
                    active_panel: Some(SecondTestPanel::persistent_name().to_string()),
                    zoom: false,
                },
                window,
                cx,
            );
        });
    });
    workspace.read_with(cx, |workspace, cx| {
        assert!(workspace.bottom_dock().read(cx).is_open());
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace
            .bottom_dock()
            .update(cx, |dock, cx| dock.set_open(false, window, cx));
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(panel, window, cx);
    });

    workspace.read_with(cx, |workspace, cx| {
        assert!(!workspace.bottom_dock().read(cx).is_open());
    });
}

#[gpui::test]
async fn test_stale_serialized_dock_state_discarded_when_panel_loading_finishes(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.restore_serialized_state(
                DockData {
                    visible: true,
                    active_panel: Some(SecondTestPanel::persistent_name().to_string()),
                    zoom: false,
                },
                window,
                cx,
            );
        });
    });

    workspace.update(cx, |workspace, cx| {
        workspace.finish_dock_restoration(cx);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(panel, window, cx);
    });
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace
                .bottom_dock()
                .read(cx)
                .active_panel()
                .map(|panel| panel.panel_id()),
            None,
            "stale dock restoration state should not replay after panel loading finished",
        );
    });
}

#[gpui::test]
async fn test_serialized_state_for_missing_panel_dropped_after_restoration_finishes(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update(cx, |workspace, cx| {
        workspace.finish_dock_restoration(cx);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.restore_serialized_state(
                DockData {
                    visible: true,
                    active_panel: Some(SecondTestPanel::persistent_name().to_string()),
                    zoom: false,
                },
                window,
                cx,
            );
        });
    });
    workspace.read_with(cx, |workspace, cx| {
        let dock = workspace.bottom_dock().read(cx);
        assert!(
            !dock.is_open(),
            "dock must not open for a panel that can no longer register",
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(panel, window, cx);
    });
    workspace.read_with(cx, |workspace, cx| {
        assert!(
            !workspace.bottom_dock().read(cx).is_open(),
            "stale dock state must not replay when the panel registers much later",
        );
    });
}

#[gpui::test]
async fn test_serialized_zoom_not_applied_while_waiting_for_serialized_panel(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    let first_panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Bottom, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
        panel
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.restore_serialized_state(
                DockData {
                    visible: true,
                    active_panel: Some(SecondTestPanel::persistent_name().to_string()),
                    zoom: true,
                },
                window,
                cx,
            );
        });
    });
    workspace.read_with(cx, |_, cx| {
            assert!(
                !first_panel.read(cx).zoomed,
                "serialized zoom should not apply to another panel while the serialized active panel is loading",
            );
        });

    let second_panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(panel.clone(), window, cx);
        panel
    });
    workspace.read_with(cx, |workspace, cx| {
        let dock = workspace.bottom_dock().read(cx);
        assert!(dock.is_open());
        assert_eq!(
            dock.active_panel().map(|panel| panel.panel_id()),
            Some(second_panel.entity_id()),
        );
        assert!(!first_panel.read(cx).zoomed);
        assert!(second_panel.read(cx).zoomed);
    });
}
