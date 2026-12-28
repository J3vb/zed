use super::*;

#[gpui::test]
async fn test_panel_size_state_persistence(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    // Fixed-width panel: pixel size is persisted to KVP and restored on re-add.
    {
        let project = Project::test(fs.clone(), [], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

        workspace.update(cx, |workspace, _cx| {
            workspace.set_random_database_id();
            workspace.bounds.size.width = px(800.);
        });

        let panel = workspace.update_in(cx, |workspace, window, cx| {
            let panel = cx.new(|cx| TestPanel::new(DockPosition::Left, 100, cx));
            workspace.add_panel(panel.clone(), window, cx);
            workspace.toggle_dock(DockPosition::Left, window, cx);
            panel
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.resize_left_dock(px(350.), window, cx);
        });

        cx.run_until_parked();

        let persisted = workspace.read_with(cx, |workspace, cx| {
            workspace.persisted_panel_size_state(TestPanel::panel_key(), cx)
        });
        assert_eq!(
            persisted.and_then(|s| s.size),
            Some(px(350.)),
            "fixed-width panel size should be persisted to KVP"
        );

        // Remove the panel and re-add a fresh instance with the same key.
        // The new instance should have its size state restored from KVP.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.remove_panel(&panel, window, cx);
        });

        workspace.update_in(cx, |workspace, window, cx| {
            let new_panel = cx.new(|cx| TestPanel::new(DockPosition::Left, 100, cx));
            workspace.add_panel(new_panel, window, cx);

            let left_dock = workspace.left_dock().read(cx);
            let size_state = left_dock
                .panel::<TestPanel>()
                .and_then(|p| left_dock.stored_panel_size_state(&p));
            assert_eq!(
                size_state.and_then(|s| s.size),
                Some(px(350.)),
                "re-added fixed-width panel should restore persisted size from KVP"
            );
        });
    }

    // Flexible panel: both pixel size and ratio are persisted and restored.
    {
        let project = Project::test(fs.clone(), [], cx).await;
        let (multi_workspace, cx) =
            cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
        let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

        workspace.update(cx, |workspace, _cx| {
            workspace.set_random_database_id();
            workspace.bounds.size.width = px(800.);
        });

        let panel = workspace.update_in(cx, |workspace, window, cx| {
            let item = cx.new(|cx| {
                TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "one.txt", cx)])
            });
            workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);

            let panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Right, 100, cx));
            workspace.add_panel(panel.clone(), window, cx);
            workspace.toggle_dock(DockPosition::Right, window, cx);
            panel
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.resize_right_dock(px(300.), window, cx);
        });

        cx.run_until_parked();

        let persisted = workspace
            .read_with(cx, |workspace, cx| {
                workspace.persisted_panel_size_state(TestPanel::panel_key(), cx)
            })
            .expect("flexible panel state should be persisted to KVP");
        assert_eq!(
            persisted.size, None,
            "flexible panel should not persist a redundant pixel size"
        );
        let original_ratio = persisted.flex.expect("panel's flex should be persisted");

        // Remove the panel and re-add: both size and ratio should be restored.
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.remove_panel(&panel, window, cx);
        });

        workspace.update_in(cx, |workspace, window, cx| {
            let new_panel = cx.new(|cx| TestPanel::new_flexible(DockPosition::Right, 100, cx));
            workspace.add_panel(new_panel, window, cx);

            let right_dock = workspace.right_dock().read(cx);
            let size_state = right_dock
                .panel::<TestPanel>()
                .and_then(|p| right_dock.stored_panel_size_state(&p))
                .expect("re-added flexible panel should have restored size state from KVP");
            assert_eq!(
                size_state.size, None,
                "re-added flexible panel should not have a persisted pixel size"
            );
            assert_eq!(
                size_state.flex,
                Some(original_ratio),
                "re-added flexible panel should restore persisted flex"
            );
        });
    }
}

#[gpui::test]
async fn test_default_size_change_resets_saved_size(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());

    let project = Project::test(fs.clone(), [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    workspace.update(cx, |workspace, _cx| {
        workspace.set_random_database_id();
        workspace.bounds.size.width = px(800.);
    });

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Left, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.toggle_dock(DockPosition::Left, window, cx);
        panel
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.resize_left_dock(px(350.), window, cx);
    });

    cx.run_until_parked();

    let dock_size = workspace.read_with(cx, |workspace, cx| {
        workspace
            .left_dock()
            .read(cx)
            .panel::<TestPanel>()
            .and_then(|panel| {
                workspace
                    .left_dock()
                    .read(cx)
                    .stored_panel_size_state(&panel)
            })
            .and_then(|s| s.size)
    });
    assert_eq!(dock_size, Some(px(350.)));

    panel.update(cx, |panel, cx| {
        panel.default_size = px(500.);
        cx.update_global::<SettingsStore, _>(|_, _| {});
    });

    cx.run_until_parked();

    let dock_size = workspace.read_with(cx, |workspace, cx| {
        workspace
            .left_dock()
            .read(cx)
            .panel::<TestPanel>()
            .and_then(|panel| {
                workspace
                    .left_dock()
                    .read(cx)
                    .stored_panel_size_state(&panel)
            })
            .and_then(|s| s.size)
    });
    assert_eq!(
        dock_size, None,
        "saved size should be cleared after default_size changes"
    );
}

#[gpui::test]
async fn test_reset_all_panel_sizes_in_dock(cx: &mut gpui::TestAppContext) {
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

    let (first_panel, second_panel) = workspace.update_in(cx, |workspace, window, cx| {
        let first_panel = cx.new(|cx| {
            let mut panel = TestPanel::new(DockPosition::Left, 100, cx);
            panel.default_size = px(350.);
            panel
        });
        let second_panel = cx.new(|cx| {
            let mut panel = TestPanel::new(DockPosition::Left, 200, cx);
            panel.default_size = px(500.);
            panel
        });
        workspace.add_panel(first_panel.clone(), window, cx);
        workspace.add_panel(second_panel.clone(), window, cx);
        workspace.left_dock().update(cx, |dock, cx| {
            dock.activate_panel(0, window, cx);
            dock.set_open(true, window, cx);
        });
        workspace.resize_left_dock(px(400.), window, cx);
        (first_panel, second_panel)
    });

    cx.dispatch_action(ResetOpenDocksSize);

    workspace.update_in(cx, |workspace, window, cx| {
        let dock = workspace.left_dock().read(cx);
        let first_panel_size = dock.stored_panel_size(&first_panel, window, cx);
        let second_panel_size = dock.stored_panel_size(&second_panel, window, cx);

        assert_eq!(first_panel_size, Some(px(350.)));
        assert_eq!(second_panel_size, Some(px(350.)));
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.left_dock().update(cx, |dock, cx| {
            dock.activate_panel(1, window, cx);
        });
        workspace.resize_left_dock(px(450.), window, cx);
    });
    cx.dispatch_action(ResetOpenDocksSize);

    workspace.update_in(cx, |workspace, window, cx| {
        let dock = workspace.left_dock().read(cx);
        let first_panel_size = dock.stored_panel_size(&first_panel, window, cx);
        let second_panel_size = dock.stored_panel_size(&second_panel, window, cx);

        assert_eq!(first_panel_size, Some(px(500.)));
        assert_eq!(second_panel_size, Some(px(500.)));
    });

    first_panel.update(cx, |panel, _| panel.flexible = true);
    second_panel.update(cx, |panel, _| panel.flexible = true);
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.resize_left_dock(px(350.), window, cx);
        workspace.left_dock().update(cx, |dock, cx| {
            dock.reset_panel_sizes(window, cx);
        });
        let dock = workspace.left_dock().read(cx);
        let first_panel_flex = dock
            .stored_panel_size_state(&first_panel)
            .and_then(|state| state.flex);
        let second_panel_flex = dock
            .stored_panel_size_state(&second_panel)
            .and_then(|state| state.flex);

        assert_eq!(
            workspace.dock_size(&dock, window, cx),
            Some(workspace.bounds.size.width / 2.)
        );
        assert!(first_panel_flex.is_none());
        assert!(second_panel_flex.is_none());
    });

    cx.update_global(|store: &mut SettingsStore, cx| {
        store.update_user_settings(cx, |settings| {
            settings.workspace.resize_all_panels_in_dock = Some(Vec::new());
        });
    });
    workspace.update_in(cx, |workspace, window, cx| {
        first_panel.update(cx, |panel, _| panel.flexible = false);
        second_panel.update(cx, |panel, _| panel.flexible = false);
        workspace.left_dock().update(cx, |dock, cx| {
            dock.activate_panel(0, window, cx);
        });
        workspace.resize_left_dock(px(400.), window, cx);
        workspace.left_dock().update(cx, |dock, cx| {
            dock.reset_panel_sizes(window, cx);
        });

        let dock = workspace.left_dock().read(cx);
        let first_panel_size = dock.stored_panel_size(&first_panel, window, cx);
        let second_panel_size = dock.stored_panel_size(&second_panel, window, cx);

        assert_eq!(first_panel_size, Some(px(350.)));
        assert_eq!(second_panel_size, Some(px(500.)));
    });
}
