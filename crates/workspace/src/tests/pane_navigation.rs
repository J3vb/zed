use super::*;

#[gpui::test]
async fn test_activate_last_pane(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    workspace.update_in(cx, |workspace, window, cx| {
        let first_item = cx.new(|cx| {
            TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "1.txt", cx)])
        });
        workspace.add_item_to_active_pane(Box::new(first_item), None, true, window, cx);
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );
    });

    let (first_pane_id, target_last_pane_id) = workspace.update(cx, |workspace, _cx| {
        let panes = workspace.center.panes();
        assert!(panes.len() >= 2);
        (
            panes.first().expect("at least one pane").entity_id(),
            panes.last().expect("at least one pane").entity_id(),
        )
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.activate_pane_at_index(&ActivatePane(0), window, cx);
    });
    workspace.update(cx, |workspace, _| {
        assert_eq!(workspace.active_pane().entity_id(), first_pane_id);
        assert_ne!(workspace.active_pane().entity_id(), target_last_pane_id);
    });

    cx.dispatch_action(ActivateLastPane);

    workspace.update(cx, |workspace, _| {
        assert_eq!(workspace.active_pane().entity_id(), target_last_pane_id);
    });
}

#[gpui::test]
async fn test_reset_pane_sizes(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    // A horizontal split of three panes whose last child is itself a vertical
    // split, so equalizing has to recurse into the nested axis.
    workspace.update_in(cx, |workspace, window, cx| {
        let item = cx.new(|cx| {
            TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "1.txt", cx)])
        });
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        );
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Down,
            window,
            cx,
        );
    });

    let nested_axis = |workspace: &Workspace| {
        let Member::Axis(top) = &workspace.center.root else {
            panic!("expected the center to be a split axis");
        };
        let nested = top
            .members
            .iter()
            .find_map(|member| match member {
                Member::Axis(axis) => Some(axis.clone()),
                Member::Pane(_) => None,
            })
            .expect("expected a nested split axis");
        (top.clone(), nested)
    };

    // Skew every axis away from uniform sizes.
    workspace.update(cx, |workspace, _| {
        let (top, nested) = nested_axis(workspace);
        *top.flexes.lock() = vec![1.6, 0.7, 0.7];
        *nested.flexes.lock() = vec![1.3, 0.7];
    });

    cx.run_until_parked();
    cx.dispatch_action(ResetPaneSizes);

    workspace.update(cx, |workspace, _| {
        let (top, nested) = nested_axis(workspace);
        assert_eq!(*top.flexes.lock(), vec![1.0; top.members.len()]);
        assert_eq!(*nested.flexes.lock(), vec![1.0; nested.members.len()]);
    });
}

#[gpui::test]
async fn test_move_focused_panel_to_next_position(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi_workspace.read_with(cx, |mw, _| mw.workspace().clone());

    // Add a new panel to the right dock, opening the dock and setting the
    // focus to the new panel.
    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);

        workspace
            .right_dock()
            .update(cx, |right_dock, cx| right_dock.set_open(true, window, cx));

        workspace.toggle_panel_focus::<TestPanel>(window, cx);

        panel
    });

    // Dispatch the `MoveFocusedPanelToNextPosition` action, moving the
    // panel to the next valid position which, in this case, is the left
    // dock.
    cx.dispatch_action(MoveFocusedPanelToNextPosition);
    workspace.update(cx, |workspace, cx| {
        assert!(workspace.left_dock().read(cx).is_open());
        assert_eq!(panel.read(cx).position, DockPosition::Left);
    });

    // Dispatch the `MoveFocusedPanelToNextPosition` action, moving the
    // panel to the next valid position which, in this case, is the bottom
    // dock.
    cx.dispatch_action(MoveFocusedPanelToNextPosition);
    workspace.update(cx, |workspace, cx| {
        assert!(workspace.bottom_dock().read(cx).is_open());
        assert_eq!(panel.read(cx).position, DockPosition::Bottom);
    });

    // Dispatch the `MoveFocusedPanelToNextPosition` action again, this time
    // around moving the panel to its initial position, the right dock.
    cx.dispatch_action(MoveFocusedPanelToNextPosition);
    workspace.update(cx, |workspace, cx| {
        assert!(workspace.right_dock().read(cx).is_open());
        assert_eq!(panel.read(cx).position, DockPosition::Right);
    });

    // Remove focus from the panel, ensuring that, if the panel is not
    // focused, the `MoveFocusedPanelToNextPosition` action does not update
    // the panel's position, so the panel is still in the right dock.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });

    cx.dispatch_action(MoveFocusedPanelToNextPosition);
    workspace.update(cx, |workspace, cx| {
        assert!(workspace.right_dock().read(cx).is_open());
        assert_eq!(panel.read(cx).position, DockPosition::Right);
    });
}

#[gpui::test]
async fn test_active_pane_updates_to_focus_target_on_removal(cx: &mut TestAppContext) {
    assert_active_pane_is_replaced_after_removal(cx, true).await;
}

#[gpui::test]
async fn test_active_pane_updates_to_fallback_on_removal(cx: &mut TestAppContext) {
    assert_active_pane_is_replaced_after_removal(cx, false).await;
}

async fn assert_active_pane_is_replaced_after_removal(
    cx: &mut TestAppContext,
    use_focus_target: bool,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    workspace.update_in(cx, |workspace, window, cx| {
        let first_pane = workspace.active_pane().clone();
        let second_pane =
            workspace.split_pane(first_pane.clone(), SplitDirection::Right, window, cx);
        workspace.set_active_pane(&second_pane, window, cx);

        let focus_target = use_focus_target.then(|| first_pane.clone());
        workspace.remove_pane(second_pane, focus_target, window, cx);

        assert_eq!(workspace.active_pane(), &first_pane);
        assert!(
            workspace
                .panes()
                .iter()
                .any(|pane| pane == workspace.active_pane()),
            "active pane should be one of the remaining workspace panes"
        );
    });
}
