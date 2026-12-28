use super::*;

#[gpui::test]
async fn test_flexible_dock_sizing(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    workspace.update(cx, |workspace, _cx| {
        workspace.set_random_database_id();
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);

        let right_dock = workspace.right_dock().clone();
        right_dock.update(cx, |dock, cx| {
            dock.set_panel_size_state(
                &panel,
                dock::PanelSizeState {
                    size: None,
                    flex: Some(1.0),
                },
                cx,
            );
        });
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(|cx| {
            TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "one.txt", cx)])
        });
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
        workspace.bounds.size.width = px(1920.);

        let dock = workspace.right_dock().read(cx);
        let initial_width = workspace
            .dock_size(&dock, window, cx)
            .expect("flexible dock should have an initial width");

        assert_eq!(initial_width, px(960.));
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );

        let center_column_count = workspace.center.full_height_column_count();
        assert_eq!(center_column_count, 2);

        let dock = workspace.right_dock().read(cx);
        assert_eq!(workspace.dock_size(&dock, window, cx).unwrap(), px(640.));

        workspace.bounds.size.width = px(2400.);

        let dock = workspace.right_dock().read(cx);
        assert_eq!(workspace.dock_size(&dock, window, cx).unwrap(), px(800.));
    });
}

#[gpui::test]
async fn test_clamp_panel_size_only_skips_flexible_width(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        let bottom_panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Bottom, 100, cx));
        let right_panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Right, 100, cx));
        workspace.add_panel(bottom_panel.clone(), window, cx);
        workspace.add_panel(right_panel.clone(), window, cx);

        let max_size = px(200.);
        workspace.bottom_dock().update(cx, |dock, cx| {
            dock.clamp_panel_size(max_size, window, cx);
            assert_eq!(
                dock.stored_panel_size_state(&bottom_panel)
                    .and_then(|state| state.size),
                Some(max_size - dock::RESIZE_HANDLE_SIZE)
            );
        });
        workspace.right_dock().update(cx, |dock, cx| {
            dock.clamp_panel_size(max_size, window, cx);
            assert_eq!(
                dock.stored_panel_size_state(&right_panel)
                    .and_then(|state| state.size),
                None
            );
        });
    });
}

#[gpui::test]
async fn test_reset_panel_mixed_modes(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    cx.update_global(|store: &mut SettingsStore, cx| {
        store.update_user_settings(cx, |settings| {
            settings.workspace.resize_all_panels_in_dock = Some(vec![settings::DockPosition::Left]);
        });
    });

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());

    // Create 4 panels, 2 with fixed width and another 2 with flexible width
    // so that we can later confirm that updating a flexible width panel
    // only affects other flexible panels, and the same with fixed width
    // panels.
    let (fixed_panel_a, fixed_panel_b, flexible_panel_a, flexible_panel_b) =
        workspace.update_in(cx, |workspace, window, cx| {
            let fixed_panel_a = cx.new(|cx| {
                let mut panel = TestPanel::new(DockPosition::Left, 100, cx);
                panel.default_size = px(350.);
                panel
            });

            let fixed_panel_b = cx.new(|cx| {
                let mut panel = TestPanel::new(DockPosition::Left, 200, cx);
                panel.default_size = px(375.);
                panel
            });

            let flexible_panel_a =
                cx.new(|cx| TestPanel::new_flexible(DockPosition::Left, 300, cx));

            let flexible_panel_b =
                cx.new(|cx| TestPanel::new_flexible(DockPosition::Left, 400, cx));

            workspace.add_panel(fixed_panel_a.clone(), window, cx);
            workspace.add_panel(fixed_panel_b.clone(), window, cx);
            workspace.add_panel(flexible_panel_a.clone(), window, cx);
            workspace.add_panel(flexible_panel_b.clone(), window, cx);

            (
                fixed_panel_a,
                fixed_panel_b,
                flexible_panel_a,
                flexible_panel_b,
            )
        });

    // We'll start by activating one of the flexible panels and ensuring
    // that resizing the dock will sync the state between the flexible
    // panels.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.left_dock().update(cx, |dock, cx| {
            dock.activate_panel(2, window, cx);
            dock.set_open(true, window, cx);
        });

        workspace.resize_left_dock(px(450.0), window, cx);

        let dock = workspace.left_dock().read(cx);
        let fixed_panel_a_size = dock.stored_panel_size(&fixed_panel_a, window, cx);
        let fixed_panel_b_size = dock.stored_panel_size(&fixed_panel_b, window, cx);
        let flexible_panel_a_flex = dock
            .stored_panel_size_state(&flexible_panel_a)
            .and_then(|state| state.flex);
        let flexible_panel_b_flex = dock
            .stored_panel_size_state(&flexible_panel_b)
            .and_then(|state| state.flex);

        assert_eq!(fixed_panel_a_size, Some(px(350.)));
        assert_eq!(fixed_panel_b_size, Some(px(375.)));
        assert!(flexible_panel_a_flex.is_some());
        assert_eq!(flexible_panel_a_flex, flexible_panel_b_flex);
    });

    // Resetting the active panel's size should continue syncing the state
    // between flexible width panels but not affect fixed width panels.
    cx.dispatch_action(ResetOpenDocksSize);

    workspace.update_in(cx, |workspace, window, cx| {
        let dock = workspace.left_dock().read(cx);
        let fixed_panel_a_size = dock.stored_panel_size(&fixed_panel_a, window, cx);
        let fixed_panel_b_size = dock.stored_panel_size(&fixed_panel_b, window, cx);
        let flexible_panel_a_flex = dock
            .stored_panel_size_state(&flexible_panel_a)
            .and_then(|state| state.flex);
        let flexible_panel_b_flex = dock
            .stored_panel_size_state(&flexible_panel_b)
            .and_then(|state| state.flex);

        assert_eq!(fixed_panel_a_size, Some(px(350.)));
        assert_eq!(fixed_panel_b_size, Some(px(375.)));
        assert_eq!(flexible_panel_a_flex, None);
        assert_eq!(flexible_panel_b_flex, None);
    });

    // Lastly, activate a fixed width panel and ensure that resetting its
    // size will affect all other fixed width panels.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.left_dock().update(cx, |dock, cx| {
            dock.activate_panel(0, window, cx);
        });

        workspace.resize_left_dock(px(450.), window, cx);
    });

    cx.dispatch_action(ResetOpenDocksSize);

    workspace.update_in(cx, |workspace, window, cx| {
        let dock = workspace.left_dock().read(cx);
        let fixed_panel_a_size = dock.stored_panel_size(&fixed_panel_a, window, cx);
        let fixed_panel_b_size = dock.stored_panel_size(&fixed_panel_b, window, cx);
        let flexible_panel_a_flex = dock
            .stored_panel_size_state(&flexible_panel_a)
            .and_then(|state| state.flex);
        let flexible_panel_b_flex = dock
            .stored_panel_size_state(&flexible_panel_b)
            .and_then(|state| state.flex);

        assert_eq!(fixed_panel_a_size, Some(px(350.)));
        assert_eq!(fixed_panel_b_size, Some(px(350.)));
        assert_eq!(flexible_panel_a_flex, None);
        assert_eq!(flexible_panel_b_flex, None);
    });
}

#[gpui::test]
async fn test_flexible_panel_left_dock_sizing(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    workspace.update(cx, |workspace, _cx| {
        workspace.bounds.size.width = px(900.);
    });

    // Step 1: Add a tab to the center pane then open a flexible panel in the left
    // dock. With one full-width center pane the default ratio is 0.5, so the panel
    // and the center pane each take half the workspace width.
    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(|cx| {
            TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "one.txt", cx)])
        });
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);

        let panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Left, 100, cx));
        workspace.add_panel(panel, window, cx);
        workspace.toggle_dock(DockPosition::Left, window, cx);

        let left_dock = workspace.left_dock().read(cx);
        let left_width = workspace
            .dock_size(&left_dock, window, cx)
            .expect("left dock should have an active panel");

        assert_eq!(
            left_width,
            workspace.bounds.size.width / 2.,
            "flexible left panel should split evenly with the center pane"
        );
    });

    // Step 2: Split the center pane left/right. The flexible panel is treated as one
    // average center column, so with two center columns it should take one third of
    // the workspace width.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );

        let left_dock = workspace.left_dock().read(cx);
        let left_width = workspace
            .dock_size(&left_dock, window, cx)
            .expect("left dock should still have an active panel after horizontal split");

        assert_eq!(
            left_width,
            workspace.bounds.size.width / 3.,
            "flexible left panel width should match the average center column width"
        );
    });

    // Step 3: Split the active center pane vertically (top/bottom). Vertical splits do
    // not change the number of center columns, so the flexible panel width stays the same.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Down,
            window,
            cx,
        );

        let left_dock = workspace.left_dock().read(cx);
        let left_width = workspace
            .dock_size(&left_dock, window, cx)
            .expect("left dock should still have an active panel after vertical split");

        assert_eq!(
            left_width,
            workspace.bounds.size.width / 3.,
            "flexible left panel width should still match the average center column width"
        );
    });

    // Step 4: Open a fixed-width panel in the right dock. The right dock's default
    // size reduces the available width, so the flexible left panel keeps matching one
    // average center column within the remaining space.
    workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 200, cx));
        workspace.add_panel(panel, window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);

        let right_dock = workspace.right_dock().read(cx);
        let right_width = workspace
            .dock_size(&right_dock, window, cx)
            .expect("right dock should have an active panel");

        let left_dock = workspace.left_dock().read(cx);
        let left_width = workspace
            .dock_size(&left_dock, window, cx)
            .expect("left dock should still have an active panel");

        let available_width = workspace.bounds.size.width - right_width;
        assert_eq!(
            left_width,
            available_width / 3.,
            "flexible left panel should keep matching one average center column"
        );
    });

    // Step 5: Toggle the right dock's panel to flexible. Now both docks use
    // column-equivalent flex sizing and the workspace width is divided among
    // left-flex, two center columns, and right-flex.
    workspace.update_in(cx, |workspace, window, cx| {
        let right_dock = workspace.right_dock().clone();
        let right_panel = right_dock
            .read(cx)
            .visible_panel()
            .expect("right dock should have a visible panel")
            .clone();
        workspace.toggle_dock_panel_flexible_size(&right_dock, right_panel.as_ref(), window, cx);

        let right_dock = right_dock.read(cx);
        let right_panel = right_dock
            .visible_panel()
            .expect("right dock should still have a visible panel");
        assert!(
            right_panel.has_flexible_size(window, cx),
            "right panel should now be flexible"
        );

        let right_size_state = right_dock
            .stored_panel_size_state(right_panel.as_ref())
            .expect("right panel should have a stored size state after toggling");
        let right_flex = right_size_state
            .flex
            .expect("right panel should have a flex value after toggling");

        let left_dock = workspace.left_dock().read(cx);
        let left_width = workspace
            .dock_size(&left_dock, window, cx)
            .expect("left dock should still have an active panel");
        let right_width = workspace
            .dock_size(&right_dock, window, cx)
            .expect("right dock should still have an active panel");

        let left_flex = workspace
            .default_dock_flex(DockPosition::Left)
            .expect("left dock should have a default flex");
        let center_column_count = workspace.center.full_height_column_count() as f32;

        let total_flex = left_flex + center_column_count + right_flex;
        let expected_left = left_flex / total_flex * workspace.bounds.size.width;
        let expected_right = right_flex / total_flex * workspace.bounds.size.width;
        assert_eq!(
            left_width, expected_left,
            "flexible left panel should share workspace width via flex ratios"
        );
        assert_eq!(
            right_width, expected_right,
            "flexible right panel should share workspace width via flex ratios"
        );
    });
}
