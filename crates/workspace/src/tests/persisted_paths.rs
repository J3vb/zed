use super::*;

#[gpui::test]
async fn test_recent_navigation_history_includes_persisted_paths(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({
            "a.rs": "",
            "b.rs": "",
        }),
    )
    .await;

    let project = Project::test(fs.clone(), [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });

    let item_a = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new_in_worktree(
            1,
            "a.rs",
            worktree_id,
            cx,
        )])
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item_a), None, true, window, cx);
    });

    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        vec![PathBuf::from(path!("/project/a.rs"))]
    );

    workspace.update(cx, |workspace, _| {
        workspace.persisted_recent_navigation_history = vec![
            PathBuf::from(path!("/project/b.rs")),
            PathBuf::from(path!("/project/a.rs")),
            PathBuf::from(path!("/outside/z.rs")),
        ];
    });

    let history = workspace.read_with(cx, |workspace, cx| {
        workspace
            .recent_navigation_history_iter(cx)
            .map(|(project_path, _)| {
                <RelPath as AsRef<Path>>::as_ref(&project_path.path).to_path_buf()
            })
            .collect::<Vec<_>>()
    });

    assert_eq!(history, vec![PathBuf::from("a.rs"), PathBuf::from("b.rs")]);
}

#[gpui::test]
async fn test_active_project_path_changes_are_persisted(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    cx.update(register_serializable_item::<TestItem>);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({
            "a.rs": "",
            "b.rs": "",
        }),
    )
    .await;
    let project = Project::test(fs, [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });
    let path_b = ProjectPath {
        worktree_id,
        path: rel_path("b.rs").into(),
    };

    let database = cx.update(|_, cx| WorkspaceDb::global(cx));
    let workspace_id = database.next_id().await.unwrap();
    workspace.update(cx, |workspace, _| workspace.set_database_id(workspace_id));

    let project_item =
        cx.update(|_, cx| TestProjectItem::new_in_worktree(1, "a.rs", worktree_id, cx));
    let item =
        cx.new(|cx| TestItem::new(cx).with_project_items(std::slice::from_ref(&project_item)));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item.clone()), None, true, window, cx);
    });

    cx.executor().advance_clock(SERIALIZATION_THROTTLE_TIME);
    cx.run_until_parked();
    assert_eq!(
        database
            .workspace_for_id(workspace_id)
            .unwrap()
            .recent_navigation_history,
        vec![PathBuf::from(path!("/project/a.rs"))]
    );
    assert!(workspace.read_with(cx, |workspace, _| {
        workspace.last_active_project_path.is_some()
    }));

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.clear_navigation_history(window, cx);
        assert!(workspace.persisted_recent_navigation_history.is_empty());
        assert!(workspace.last_active_project_path.is_none());
    });
    item.update(cx, |_, cx| {
        cx.emit(ItemEvent::UpdateBreadcrumbs);
    });
    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        vec![PathBuf::from(path!("/project/a.rs"))]
    );

    project_item.update(cx, |project_item, _| {
        project_item.project_path = Some(path_b.clone());
    });
    item.update(cx, |_, cx| {
        cx.emit(ItemEvent::UpdateBreadcrumbs);
    });
    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        vec![
            PathBuf::from(path!("/project/b.rs")),
            PathBuf::from(path!("/project/a.rs")),
        ]
    );

    cx.executor().advance_clock(SERIALIZATION_THROTTLE_TIME);
    cx.run_until_parked();
    let serialized_workspace = database.workspace_for_id(workspace_id).unwrap();
    assert_eq!(
        serialized_workspace.recent_navigation_history,
        vec![
            PathBuf::from(path!("/project/b.rs")),
            PathBuf::from(path!("/project/a.rs")),
        ]
    );

    assert!(workspace.read_with(cx, |workspace, _| {
        workspace._schedule_serialize_workspace.is_none()
    }));
    item.update(cx, |_, cx| {
        cx.emit(ItemEvent::UpdateBreadcrumbs);
    });
    assert!(workspace.read_with(cx, |workspace, _| {
        workspace._schedule_serialize_workspace.is_none()
    }));

    workspace.update(cx, |workspace, _| {
        workspace.persisted_recent_navigation_history.clear();
    });
    workspace
        .update_in(cx, |_, window, cx| {
            Workspace::load_workspace(serialized_workspace, Vec::new(), window, cx)
        })
        .await
        .unwrap();
    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        vec![
            PathBuf::from(path!("/project/b.rs")),
            PathBuf::from(path!("/project/a.rs")),
        ]
    );
}

#[gpui::test]
async fn test_persisted_recent_navigation_history_is_bounded_mru(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/project"), json!({})).await;
    let project = Project::test(fs, [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let worktree_id = project.update(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });
    for index in 0..=MAX_RECENT_SELECTIONS {
        workspace.update(cx, |workspace, cx| {
            assert!(workspace.remember_navigation_history_path(
                &ProjectPath {
                    worktree_id,
                    path: rel_path(&format!("{index}.rs")).into(),
                },
                cx,
            ));
        });
    }

    let expected = (1..=MAX_RECENT_SELECTIONS)
        .rev()
        .map(|index| PathBuf::from(path!("/project")).join(format!("{index}.rs")))
        .collect::<Vec<_>>();
    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        expected
    );

    workspace.update(cx, |workspace, cx| {
        assert!(workspace.remember_navigation_history_path(
            &ProjectPath {
                worktree_id,
                path: rel_path("10.rs").into(),
            },
            cx,
        ));
    });
    let history = workspace.read_with(cx, |workspace, _| {
        workspace.persisted_recent_navigation_history.clone()
    });
    assert_eq!(history.len(), MAX_RECENT_SELECTIONS);
    assert_eq!(
        history.first(),
        Some(&PathBuf::from(path!("/project/10.rs")))
    );
    assert_eq!(
        history
            .iter()
            .filter(|path| *path == path!("/project/10.rs"))
            .count(),
        1
    );
}

#[gpui::test]
async fn test_project_rename_updates_persisted_navigation_history(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/project"),
        json!({
            "dir": { "a.rs": "" },
            "other.rs": "",
        }),
    )
    .await;
    let project = Project::test(fs, [path!("/project").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));
    let (worktree_id, directory_entry_id) = project.update(cx, |project, cx| {
        let worktree_id = project.worktrees(cx).next().unwrap().read(cx).id();
        let directory_path = ProjectPath {
            worktree_id,
            path: rel_path("dir").into(),
        };
        let entry_id = project.entry_for_path(&directory_path, cx).unwrap().id;
        (worktree_id, entry_id)
    });

    workspace.update(cx, |workspace, _| {
        workspace.persisted_recent_navigation_history = vec![
            PathBuf::from(path!("/project/other.rs")),
            PathBuf::from(path!("/project/dir/a.rs")),
            PathBuf::from(path!("/project/renamed/a.rs")),
        ];
    });

    project
        .update(cx, |project, cx| {
            project.rename_entry(
                directory_entry_id,
                ProjectPath {
                    worktree_id,
                    path: rel_path("renamed").into(),
                },
                cx,
            )
        })
        .await
        .unwrap();
    cx.run_until_parked();

    assert_eq!(
        workspace.read_with(cx, |workspace, _| {
            workspace.persisted_recent_navigation_history.clone()
        }),
        vec![
            PathBuf::from(path!("/project/other.rs")),
            PathBuf::from(path!("/project/renamed/a.rs")),
        ]
    );
}
