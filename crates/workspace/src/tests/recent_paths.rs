use super::*;

#[gpui::test]
async fn test_most_recent_active_path_skips_read_only_paths(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({
            "src": { "main.py": "" },
            ".venv": { "lib": { "dep.py": "" } },
        }),
    )
    .await;

    let project = Project::test(fs.clone(), [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    // Configure .venv as read-only
    workspace.update_in(cx, |_workspace, _window, cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store
                .set_user_settings(r#"{"read_only_files": ["**/.venv/**"]}"#, cx)
                .ok();
        });
    });

    let item_dep = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new_in_worktree(
            1001,
            ".venv/lib/dep.py",
            worktree_id,
            cx,
        )])
    });

    // dep.py is active but matches read_only_files → should be skipped
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_dep.clone()), None, true, window, cx);
    });
    let path = workspace.read_with(cx, |workspace, cx| workspace.most_recent_active_path(cx));
    assert_eq!(path, None);
}

#[gpui::test]
async fn test_recent_navigation_history_tracks_removed_entries(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({
            "dir": { "deleted.rs": "", "excluded.rs": "" },
            "dir2": { "retained.rs": "" },
            "replaced.rs": "old",
        }),
    )
    .await;
    fs.insert_tree(path!("/other"), json!({ "dir": { "deleted.rs": "" } }))
        .await;
    let project = Project::test(
        fs.clone(),
        [path!("/project").as_ref(), path!("/other").as_ref()],
        cx,
    )
    .await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let database = cx.update(|_, cx| WorkspaceDb::global(cx));
    let workspace_id = database.next_id().await.unwrap();
    let original_history = [
        path!("/project/dir/deleted.rs"),
        path!("/project/dir/excluded.rs"),
        path!("/project/dir2/retained.rs"),
        path!("/project/replaced.rs"),
        path!("/other/dir/deleted.rs"),
    ]
    .map(PathBuf::from)
    .to_vec();
    workspace.update(cx, |workspace, _| {
        workspace.set_database_id(workspace_id);
        workspace.persisted_recent_navigation_history = original_history.clone();
    });
    let excluded_path = project.read_with(cx, |project, cx| {
        project
            .project_path_for_absolute_path(Path::new(path!("/project/dir/excluded.rs")), cx)
            .unwrap()
    });
    let _excluded_buffer = project
        .update(cx, |project, cx| project.open_buffer(excluded_path, cx))
        .await
        .unwrap();
    cx.update(|_, cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.project.worktree.file_scan_exclusions =
                    Some(SplicingVec::from(vec!["**/excluded.rs".to_owned()]));
            });
        });
    });
    cx.run_until_parked();
    project.read_with(cx, |project, cx| {
        let path = project
            .project_path_for_absolute_path(Path::new(path!("/project/dir/excluded.rs")), cx)
            .unwrap();
        assert!(project.entry_for_path(&path, cx).is_none());
    });
    assert_eq!(
        workspace.read_with(cx, |workspace, _| workspace
            .persisted_recent_navigation_history
            .clone()),
        original_history
    );

    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace
                .recent_navigation_history_iter(cx)
                .map(|(_, path)| path.unwrap())
                .collect::<Vec<_>>(),
            original_history
        );
    });

    fs.pause_events();
    fs.remove_file(
        Path::new(path!("/project/replaced.rs")),
        RemoveOptions::default(),
    )
    .await
    .unwrap();
    fs.insert_file(path!("/project/replaced.rs"), b"new".to_vec())
        .await;
    fs.unpause_events_and_flush();
    cx.run_until_parked();
    assert_eq!(
        workspace.read_with(cx, |workspace, _| workspace
            .persisted_recent_navigation_history
            .clone()),
        original_history
    );

    let (worktree_id, directory_entry_id) = project.read_with(cx, |project, cx| {
        let path = project
            .project_path_for_absolute_path(Path::new(path!("/project/dir")), cx)
            .unwrap();
        (
            path.worktree_id,
            project.entry_for_path(&path, cx).unwrap().id,
        )
    });
    fs.remove_dir(
        Path::new(path!("/project/dir")),
        RemoveOptions {
            recursive: true,
            ..RemoveOptions::default()
        },
    )
    .await
    .unwrap();
    cx.run_until_parked();
    let expected = [
        path!("/project/dir2/retained.rs"),
        path!("/project/replaced.rs"),
        path!("/other/dir/deleted.rs"),
    ]
    .map(PathBuf::from)
    .to_vec();
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.persisted_recent_navigation_history, expected);
        assert_eq!(
            workspace
                .recent_navigation_history_iter(cx)
                .map(|(_, path)| path.unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    });
    let metadata_calls = fs.metadata_call_count();
    workspace.update(cx, |workspace, cx| {
        workspace.persisted_recent_navigation_history = original_history;
        workspace.remove_deleted_navigation_history(
            worktree_id,
            &vec![(
                rel_path("dir").into(),
                directory_entry_id,
                PathChange::Removed,
            )]
            .into(),
            cx,
        );
        assert_eq!(workspace.persisted_recent_navigation_history, expected);
    });
    cx.run_until_parked();
    assert_eq!(fs.metadata_call_count(), metadata_calls);
    cx.executor().advance_clock(SERIALIZATION_THROTTLE_TIME);
    cx.run_until_parked();
    assert_eq!(
        database
            .workspace_for_id(workspace_id)
            .unwrap()
            .recent_navigation_history,
        expected
    );
}

#[gpui::test]
async fn test_recent_navigation_history_preserves_live_deleted_buffers(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({ "a.rs": "a", "b.rs": "b", "c.rs": "c" }),
    )
    .await;
    let project = Project::test(fs.clone(), [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let path_a = project.read_with(cx, |project, cx| {
        project
            .project_path_for_absolute_path(Path::new(path!("/project/a.rs")), cx)
            .unwrap()
    });
    let buffer = project
        .update(cx, |project, cx| project.open_buffer(path_a.clone(), cx))
        .await
        .unwrap();
    let (entry_id_a, entry_id_b) = project.read_with(cx, |project, cx| {
        let path_b = ProjectPath {
            worktree_id: path_a.worktree_id,
            path: rel_path("b.rs").into(),
        };
        (
            project.entry_for_path(&path_a, cx).unwrap().id.to_proto(),
            project.entry_for_path(&path_b, cx).unwrap().id.to_proto(),
        )
    });
    let item_a =
        cx.new(|cx| {
            TestItem::new(cx).with_dirty(true).with_project_items(&[
                TestProjectItem::new_in_worktree(entry_id_a, "a.rs", path_a.worktree_id, cx),
            ])
        });
    let item_b = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new_in_worktree(
            entry_id_b,
            "b.rs",
            path_a.worktree_id,
            cx,
        )])
    });
    let pane = workspace.read_with(cx, |workspace, _| workspace.active_pane().clone());
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_a.clone()), None, true, window, cx);
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_b.clone()), None, true, window, cx);
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.activate_item(&item_a, false, false, window, cx);
    });
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.persisted_recent_navigation_history,
            vec![
                PathBuf::from(path!("/project/a.rs")),
                PathBuf::from(path!("/project/b.rs"))
            ]
        );
    });
    fs.remove_file(Path::new(path!("/project/a.rs")), RemoveOptions::default())
        .await
        .unwrap();
    cx.run_until_parked();
    let expected = vec![PathBuf::from(path!("/project/b.rs"))];
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.persisted_recent_navigation_history, expected);
        assert_eq!(workspace.last_active_project_path, None);
        assert_eq!(
            workspace
                .recent_navigation_history_iter(cx)
                .map(|(_, path)| path.unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    });
    pane.read_with(cx, |pane, cx| {
        assert_eq!(pane.items_len(), 2);
        let mut paths = Vec::new();
        pane.nav_history()
            .for_each_entry(cx, &mut |entry, (path, _)| {
                if entry.item.id() == item_a.entity_id() {
                    paths.push(path);
                }
            });
        assert_eq!(paths, vec![path_a.clone()]);
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.activate_item(&item_b, false, false, window, cx);
    });
    workspace
        .update_in(cx, |workspace, window, cx| {
            workspace.go_back(pane.downgrade(), window, cx)
        })
        .await
        .unwrap();
    assert_eq!(
        workspace.read_with(cx, |workspace, cx| workspace
            .active_item(cx)
            .unwrap()
            .item_id()),
        item_a.entity_id()
    );
    project
        .update(cx, |project, cx| project.save_buffer(buffer.clone(), cx))
        .await
        .unwrap();
    item_a.update(cx, |_, cx| cx.emit(ItemEvent::UpdateBreadcrumbs));
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(
            workspace.persisted_recent_navigation_history,
            vec![
                PathBuf::from(path!("/project/a.rs")),
                PathBuf::from(path!("/project/b.rs"))
            ]
        );
    });

    let path_c = ProjectPath {
        worktree_id: path_a.worktree_id,
        path: rel_path("c.rs").into(),
    };
    let buffer_c = project
        .update(cx, |project, cx| project.open_buffer(path_c.clone(), cx))
        .await
        .unwrap();
    let entry_id_c = project.read_with(cx, |project, cx| {
        project.entry_for_path(&path_c, cx).unwrap().id.to_proto()
    });
    let item_c = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new_in_worktree(
            entry_id_c,
            "c.rs",
            path_a.worktree_id,
            cx,
        )])
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_c.clone()), None, true, window, cx);
    });
    for path in [path!("/project/a.rs"), path!("/project/c.rs")] {
        fs.remove_file(Path::new(path), RemoveOptions::default())
            .await
            .unwrap();
    }
    cx.run_until_parked();
    pane.update_in(cx, |pane, window, cx| {
        pane.remove_item(item_a.entity_id(), false, false, window, cx);
        pane.remove_item(item_c.entity_id(), false, false, window, cx);
    });
    drop(buffer);
    drop(buffer_c);
    drop(item_a);
    drop(item_c);
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.persisted_recent_navigation_history, expected);
        assert_eq!(
            workspace
                .recent_navigation_history_iter(cx)
                .map(|(_, path)| path.unwrap())
                .collect::<Vec<_>>(),
            expected
        );
    });
}
