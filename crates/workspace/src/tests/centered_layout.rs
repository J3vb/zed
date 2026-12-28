use super::*;

#[gpui::test]
async fn test_active_pane_decorations_follow_window_focus(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    // Decorations are only painted for splits, so a second pane is needed.
    add_an_item_to_active_pane(cx, &workspace, 1);
    let second_pane = split_pane(cx, &workspace);
    add_an_item_to_active_pane(cx, &workspace, 2);

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Left, 0, cx));
        workspace.add_panel(panel.clone(), window, cx);
        panel
    });
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        assert_eq!(workspace.active_pane(), &second_pane);
        let result = render_center_group(workspace, window, cx);
        assert!(result.contains_active_pane);
        assert_eq!(
            result.decorated_pane_ix,
            Some(1),
            "the active pane should be decorated while it has focus"
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
    });
    cx.run_until_parked();
    workspace.update_in(cx, |_, window, cx| {
        assert!(panel.focus_handle(cx).is_focused(window));
    });

    workspace.update_in(cx, |workspace, window, cx| {
        assert_eq!(workspace.active_pane(), &second_pane);
        let result = render_center_group(workspace, window, cx);
        assert!(result.contains_active_pane);
        assert_eq!(
            result.decorated_pane_ix, None,
            "an unfocused group should not decorate its active pane"
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        let focus_handle = workspace.active_pane().read(cx).focus_handle(cx);
        window.focus(&focus_handle, cx);
    });
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        let result = render_center_group(workspace, window, cx);
        assert_eq!(result.decorated_pane_ix, Some(1));
    });
}

#[gpui::test]
async fn test_centered_layout_with_zoomed_pane(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    add_an_item_to_active_pane(cx, &workspace, 1);
    let second_pane = split_pane(cx, &workspace);
    add_an_item_to_active_pane(cx, &workspace, 2);

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_centered_layout(&ToggleCenteredLayout, window, cx);
    });
    cx.run_until_parked();

    assert_eq!(
        zoomed_padding_bounds(cx),
        (None, None),
        "nothing is zoomed, so the zoom overlay should not be padded"
    );

    second_pane.update_in(cx, |pane, window, cx| pane.zoom_in(&ZoomIn, window, cx));
    cx.run_until_parked();

    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.zoomed,
            Some(second_pane.downgrade().into()),
            "the pane should be zoomed"
        );
        assert_eq!(
            workspace.center.panes().len(),
            2,
            "the split should survive the zoom"
        );
    });

    assert_zoomed_pane_is_padded(cx);

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_centered_layout(&ToggleCenteredLayout, window, cx);
    });
    cx.run_until_parked();

    assert_eq!(
        zoomed_padding_bounds(cx),
        (None, None),
        "turning the centered layout off should remove the padding"
    );

    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.zoomed,
            Some(second_pane.downgrade().into()),
            "the pane should stay zoomed while toggling the centered layout"
        );
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_centered_layout(&ToggleCenteredLayout, window, cx);
    });
    cx.run_until_parked();

    assert_zoomed_pane_is_padded(cx);
}

#[gpui::test]
async fn test_centered_layout_with_zoomed_dock(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, None, cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    add_an_item_to_active_pane(cx, &workspace, 1);
    let panel = workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_centered_layout(&ToggleCenteredLayout, window, cx);
        let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);
        panel
    });
    cx.run_until_parked();

    panel.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
    cx.run_until_parked();

    workspace.read_with(cx, |workspace, _| {
        assert!(workspace.centered_layout);
        assert_eq!(workspace.zoomed, Some(panel.to_any().downgrade()));
        assert_eq!(workspace.zoomed_position, Some(DockPosition::Right));
    });
    assert_eq!(
        zoomed_padding_bounds(cx),
        (None, None),
        "a zoomed dock should not receive centered layout padding"
    );
}

fn zoomed_padding_bounds(
    cx: &mut VisualTestContext,
) -> (Option<Bounds<Pixels>>, Option<Bounds<Pixels>>) {
    (
        cx.debug_bounds("zoomed_centered_layout_left_padding"),
        cx.debug_bounds("zoomed_centered_layout_right_padding"),
    )
}

fn assert_zoomed_pane_is_padded(cx: &mut VisualTestContext) {
    let (Some(left), Some(right)) = zoomed_padding_bounds(cx) else {
        panic!("a centered zoomed pane should have padding on both sides");
    };
    let content = cx
        .debug_bounds("zoomed_centered_layout_content")
        .expect("a centered zoomed pane should render its content");
    assert!(left.size.width > px(0.));
    assert_eq!(
        left.size.width, right.size.width,
        "the zoomed pane should be horizontally centered"
    );
    assert!(content.size.width > px(0.));
    assert!(
        left.right() <= content.left() && content.right() <= right.left(),
        "the zoomed pane should sit between the paddings: left {left:?}, content {content:?}, right {right:?}"
    );
}
