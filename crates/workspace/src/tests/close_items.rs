use super::*;

#[gpui::test]
async fn test_close_item_in_all_panes(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree("/root", json!({ "test.txt": "" })).await;

    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let pane_a = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    // Add item to pane A with project path
    let item_a = cx
        .new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "test.txt", cx)]));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_a.clone()), None, true, window, cx)
    });

    // Split to create pane B
    let pane_b = workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(pane_a.clone(), SplitDirection::Right, window, cx)
    });

    // Add item with SAME project path to pane B, and pin it
    let item_b = cx
        .new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "test.txt", cx)]));
    pane_b.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item_b.clone()), true, true, None, window, cx);
        pane.set_pinned_count(1);
    });

    assert_eq!(pane_a.read_with(cx, |pane, _| pane.items_len()), 1);
    assert_eq!(pane_b.read_with(cx, |pane, _| pane.items_len()), 1);

    // close_pinned: false should only close the unpinned copy
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_item_in_all_panes(
            &CloseItemInAllPanes {
                save_intent: Some(SaveIntent::Close),
                close_pinned: false,
            },
            window,
            cx,
        )
    });
    cx.executor().run_until_parked();

    let item_count_a = pane_a.read_with(cx, |pane, _| pane.items_len());
    let item_count_b = pane_b.read_with(cx, |pane, _| pane.items_len());
    assert_eq!(item_count_a, 0, "Unpinned item in pane A should be closed");
    assert_eq!(item_count_b, 1, "Pinned item in pane B should remain");

    // Split again, seeing as closing the previous item also closed its
    // pane, so only pane remains, which does not allow us to properly test
    // that both items close when `close_pinned: true`.
    let pane_c = workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(pane_b.clone(), SplitDirection::Right, window, cx)
    });

    // Add an item with the same project path to pane C so that
    // close_item_in_all_panes can determine what to close across all panes
    // (it reads the active item from the active pane, and split_pane
    // creates an empty pane).
    let item_c = cx
        .new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "test.txt", cx)]));
    pane_c.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item_c.clone()), true, true, None, window, cx);
    });

    // close_pinned: true should close the pinned copy too
    workspace.update_in(cx, |workspace, window, cx| {
        let panes_count = workspace.panes().len();
        assert_eq!(panes_count, 2, "Workspace should have two panes (B and C)");

        workspace.close_item_in_all_panes(
            &CloseItemInAllPanes {
                save_intent: Some(SaveIntent::Close),
                close_pinned: true,
            },
            window,
            cx,
        )
    });
    cx.executor().run_until_parked();

    let item_count_b = pane_b.read_with(cx, |pane, _| pane.items_len());
    let item_count_c = pane_c.read_with(cx, |pane, _| pane.items_len());
    assert_eq!(item_count_b, 0, "Pinned item in pane B should be closed");
    assert_eq!(item_count_c, 0, "Unpinned item in pane C should be closed");
}

#[gpui::test]
async fn test_close_item_in_all_panes_closes_invalid_items(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/root"), json!({ "file.bin": "" }))
        .await;

    let project = Project::test(fs, [path!("/root").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let pane_a = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    let pane_b = workspace.update_in(cx, |workspace, window, cx| workspace.add_pane(window, cx));

    assert_eq!(pane_a.read_with(cx, |pane, _| pane.items_len()), 0);
    assert_eq!(pane_b.read_with(cx, |pane, _| pane.items_len()), 0);

    let invalid_item_view = |cx: &mut VisualTestContext| {
        cx.update(|window, cx| {
            let absolute_path = path!("/root/file.bin").as_ref();
            let (worktree, path) = project.read(cx).find_worktree(absolute_path, cx).unwrap();
            let worktree_id = worktree.read(cx).id();
            let project_path = ProjectPath { worktree_id, path };

            cx.new(|cx| {
                InvalidItemView::new(
                    absolute_path,
                    true,
                    &anyhow::anyhow!("binary file"),
                    window,
                    cx,
                )
                .with_project_path(worktree, project_path)
            })
        })
    };

    let item = invalid_item_view(cx);
    pane_a.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item), true, true, None, window, cx)
    });

    let item = invalid_item_view(cx);
    pane_b.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item), true, true, None, window, cx)
    });

    assert_eq!(pane_a.read_with(cx, |pane, _| pane.items_len()), 1);
    assert_eq!(pane_b.read_with(cx, |pane, _| pane.items_len()), 1);

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.close_item_in_all_panes(&CloseItemInAllPanes::default(), window, cx)
    });
    cx.executor().run_until_parked();

    assert_eq!(pane_a.read_with(cx, |pane, _| pane.items_len()), 0);
    assert_eq!(pane_b.read_with(cx, |pane, _| pane.items_len()), 0);
}

#[gpui::test]
async fn test_pane_close_active_item(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());
    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);

        workspace
            .right_dock()
            .update(cx, |right_dock, cx| right_dock.set_open(true, window, cx));

        panel
    });

    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    let item_a = cx.new(TestItem::new);
    let item_b = cx.new(TestItem::new);
    let item_a_id = item_a.entity_id();
    let item_b_id = item_b.entity_id();

    pane.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item_a.clone()), true, true, None, window, cx);
        pane.add_item(Box::new(item_b.clone()), true, true, None, window, cx);
    });

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.items_len(), 2);
        assert_eq!(pane.active_item().unwrap().item_id(), item_b_id);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });

    workspace.update_in(cx, |_, window, cx| {
        assert!(panel.read(cx).focus_handle(cx).contains_focused(window, cx));
    });

    // Assert that the `pane::CloseActiveItem` action is handled at the
    // workspace level when one of the dock panels is focused and, in that
    // case, the center pane's active item is closed but the focus is not
    // moved.
    cx.dispatch_action(pane::CloseActiveItem::default());
    cx.run_until_parked();

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.items_len(), 1);
        assert_eq!(pane.active_item().unwrap().item_id(), item_a_id);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(workspace.right_dock().read(cx).is_open());
        assert!(panel.read(cx).focus_handle(cx).contains_focused(window, cx));
    });
}

#[gpui::test]
async fn test_pane_close_active_item_from_dock_with_all_tabs_pinned(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());
    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);

        workspace
            .right_dock()
            .update(cx, |right_dock, cx| right_dock.set_open(true, window, cx));

        panel
    });

    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    let item_a = cx.new(TestItem::new);
    let item_b = cx.new(TestItem::new);
    let item_b_id = item_b.entity_id();

    pane.update_in(cx, |pane, window, cx| {
        pane.add_item(Box::new(item_a.clone()), true, true, None, window, cx);
        pane.add_item(Box::new(item_b.clone()), true, true, None, window, cx);
        pane.set_pinned_count(2);
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });

    workspace.update_in(cx, |_, window, cx| {
        assert!(panel.read(cx).focus_handle(cx).contains_focused(window, cx));
    });

    // Every center tab is pinned, so with `close_pinned` unset this must be
    // a no-op. Dispatching it from the focused dock used to panic by
    // re-entering the workspace while it was still mid-update.
    cx.dispatch_action(pane::CloseActiveItem::default());
    cx.run_until_parked();

    pane.read_with(cx, |pane, _| {
        assert_eq!(pane.items_len(), 2);
        assert_eq!(pane.active_item().unwrap().item_id(), item_b_id);
    });
}
