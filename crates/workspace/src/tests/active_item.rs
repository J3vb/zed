use super::*;

#[gpui::test]
async fn test_clearing_title_bar_restores_editor_focus(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) = cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
    let title_bar = cx.new(|cx| TestItem::new(cx));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_titlebar_item(title_bar.clone().into(), window, cx);
    });
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&workspace.titlebar_focus_handle, cx);
        assert!(workspace.titlebar_focus_handle.contains_focused(window, cx));

        workspace.clear_titlebar_item(window, cx);
        assert!(workspace.titlebar_item().is_none());
        assert!(workspace.active_pane.focus_handle(cx).is_focused(window));

        workspace.clear_titlebar_item(window, cx);
        assert!(workspace.active_pane.focus_handle(cx).is_focused(window));
    });

    let panel = workspace.update_in(cx, |workspace, window, cx| {
        workspace.set_titlebar_item(title_bar.into(), window, cx);
        let panel = cx.new(|cx| TestPanel::new_with_activation_child(DockPosition::Right, 100, cx));
        workspace.add_panel(panel.clone(), window, cx);
        workspace.toggle_dock(DockPosition::Right, window, cx);
        panel
    });
    cx.run_until_parked();
    panel.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        window.focus(&workspace.titlebar_focus_handle, cx);
    });
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        assert_eq!(workspace.zoomed_position, Some(DockPosition::Right));
        workspace.clear_titlebar_item(window, cx);
    });
    cx.run_until_parked();
    workspace.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();

    workspace.update_in(cx, |workspace, window, cx| {
        assert!(workspace.titlebar_item().is_none());
        assert!(workspace.right_dock().read(cx).is_open());
        assert_eq!(workspace.zoomed, Some(panel.to_any().downgrade()));
        assert_eq!(workspace.zoomed_position, Some(DockPosition::Right));
        assert!(
            panel
                .read(cx)
                .activation_focus_handle
                .as_ref()
                .unwrap()
                .is_focused(window)
        );
        assert!(panel.read(cx).focus_handle(cx).contains_focused(window, cx));
    });
}

#[gpui::test]
async fn test_tab_disambiguation(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    // Adding an item with no ambiguity renders the tab without detail.
    let item1 = cx.new(|cx| {
        let mut item = TestItem::new(cx);
        item.tab_descriptions = Some(vec!["c", "b1/c", "a/b1/c"]);
        item
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item1.clone()), None, true, window, cx);
    });
    item1.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(0)));

    // Adding an item that creates ambiguity increases the level of detail on
    // both tabs.
    let item2 = cx.new_window_entity(|_window, cx| {
        let mut item = TestItem::new(cx);
        item.tab_descriptions = Some(vec!["c", "b2/c", "a/b2/c"]);
        item
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item2.clone()), None, true, window, cx);
    });
    item1.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(1)));
    item2.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(1)));

    // Adding an item that creates ambiguity increases the level of detail only
    // on the ambiguous tabs. In this case, the ambiguity can't be resolved so
    // we stop at the highest detail available.
    let item3 = cx.new(|cx| {
        let mut item = TestItem::new(cx);
        item.tab_descriptions = Some(vec!["c", "b2/c", "a/b2/c"]);
        item
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item3.clone()), None, true, window, cx);
    });
    item1.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(1)));
    item2.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(3)));
    item3.read_with(cx, |item, _| assert_eq!(item.tab_detail.get(), Some(3)));
}

#[gpui::test]
async fn test_tracking_active_path(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root1",
        json!({
            "one.txt": "",
            "two.txt": "",
        }),
    )
    .await;
    fs.insert_tree(
        "/root2",
        json!({
            "three.txt": "",
        }),
    )
    .await;

    let project = Project::test(fs, ["root1".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let item1 = cx
        .new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "one.txt", cx)]));
    let item2 = cx
        .new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(2, "two.txt", cx)]));

    // Add an item to an empty pane
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item1), None, true, window, cx)
    });
    project.update(cx, |project, cx| {
        assert_eq!(
            project.active_entry(),
            project
                .entry_for_path(&(worktree_id, rel_path("one.txt")).into(), cx)
                .map(|e| e.id)
        );
    });
    assert_eq!(cx.window_title().as_deref(), Some("root1 — one.txt"));

    // Add a second item to a non-empty pane
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item2), None, true, window, cx)
    });
    assert_eq!(cx.window_title().as_deref(), Some("root1 — two.txt"));
    project.update(cx, |project, cx| {
        assert_eq!(
            project.active_entry(),
            project
                .entry_for_path(&(worktree_id, rel_path("two.txt")).into(), cx)
                .map(|e| e.id)
        );
    });

    // Close the active item
    pane.update_in(cx, |pane, window, cx| {
        pane.close_active_item(&Default::default(), window, cx)
    })
    .await
    .unwrap();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — one.txt"));
    project.update(cx, |project, cx| {
        assert_eq!(
            project.active_entry(),
            project
                .entry_for_path(&(worktree_id, rel_path("one.txt")).into(), cx)
                .map(|e| e.id)
        );
    });

    // Add a project folder
    project
        .update(cx, |project, cx| {
            project.find_or_create_worktree("root2", true, cx)
        })
        .await
        .unwrap();
    assert_eq!(cx.window_title().as_deref(), Some("root1, root2 — one.txt"));

    // Remove a project folder
    project.update(cx, |project, cx| project.remove_worktree(worktree_id, cx));
    assert_eq!(cx.window_title().as_deref(), Some("root2 — one.txt"));
}

#[gpui::test]
async fn test_document_path_updates_with_active_item(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root",
        json!({
            "one.txt": "",
            "two.txt": "",
        }),
    )
    .await;

    let project = Project::test(fs, ["root".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let item1 = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[new_test_project_item(
            1,
            "one.txt",
            worktree_id,
            cx,
        )])
    });
    let item2 = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[new_test_project_item(
            2,
            "two.txt",
            worktree_id,
            cx,
        )])
    });

    // Initially no document path
    assert_eq!(cx.document_path(), None);

    // Add an item - document path should be set
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item1), None, true, window, cx)
    });
    assert_eq!(
        cx.document_path(),
        Some(std::path::PathBuf::from("root/one.txt"))
    );

    // Add a second item - document path should update
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item2), None, true, window, cx)
    });
    assert_eq!(
        cx.document_path(),
        Some(std::path::PathBuf::from("root/two.txt"))
    );

    // Close the active item - document path should revert to first item
    pane.update_in(cx, |pane, window, cx| {
        pane.close_active_item(&Default::default(), window, cx)
    })
    .await
    .unwrap();
    assert_eq!(
        cx.document_path(),
        Some(std::path::PathBuf::from("root/one.txt"))
    );

    // Close all items - document path should be cleared
    pane.update_in(cx, |pane, window, cx| {
        pane.close_active_item(&Default::default(), window, cx)
    })
    .await
    .unwrap();
    assert_eq!(cx.document_path(), None);
}

#[gpui::test]
async fn test_open_url_or_file_routes_urls(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/root",
        json!({
            "file.txt": "content",
            "subdir": {
                "nested.txt": "nested content"
            }
        }),
    )
    .await;

    let project = Project::test(fs, [path!("/root").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    // Test opening an HTTPS URL - should go to open_url
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_url_or_file("https://example.com", None, window, cx);
    });
    assert_eq!(cx.opened_url(), Some("https://example.com".to_string()));

    // Test opening an HTTP URL - should go to open_url
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_url_or_file("http://example.com", None, window, cx);
    });
    assert_eq!(cx.opened_url(), Some("http://example.com".to_string()));

    // Test opening other URI schemes - should go to open_url
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_url_or_file("mailto:test@example.com", None, window, cx);
    });
    assert_eq!(cx.opened_url(), Some("mailto:test@example.com".to_string()));

    // Test opening a path that doesn't exist and doesn't match project - should fallback to open_url
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.open_url_or_file("nonexistent.txt", None, window, cx);
    });
    assert_eq!(cx.opened_url(), Some("nonexistent.txt".to_string()));
}
