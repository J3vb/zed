use super::*;

#[gpui::test]
async fn test_window_title_format_setting(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, ["root1".as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "src/one.txt", cx)])
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx)
    });
    assert_eq!(cx.window_title().as_deref(), Some("root1 — one.txt"));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format =
                    Some("${projectName}${separator}${relativePath}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    // `${relativePath}` renders with the project's path style, which uses
    // `\` separators on Windows.
    let expected_relative_path = cx.update(|_, cx| {
        let path_style = project.read(cx).path_style(cx);
        rel_path("src/one.txt").display(path_style).to_string()
    });
    assert_eq!(
        cx.window_title().as_deref(),
        Some(format!("root1 — {expected_relative_path}").as_str())
    );

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.close_panel_on_toggle = Some(true);
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some(format!("root1 — {expected_relative_path}").as_str())
    );

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_separator = Some(" | ".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some(format!("root1 | {expected_relative_path}").as_str())
    );

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format =
                    Some("${projectName}${separator}${remoteHost}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1"));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format = Some("${typoName}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 | one.txt"));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format = Some("  ".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 | one.txt"));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format = Some(" ${remoteHost}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 | one.txt"));
}

#[gpui::test]
async fn test_window_title_format_path_variables(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/root1"), json!({ "src": { "one.txt": "" } }))
        .await;
    fs.insert_tree(path!("/root2"), json!({})).await;
    let project = Project::test(
        fs.clone(),
        [path!("/root1").as_ref(), path!("/root2").as_ref()],
        cx,
    )
    .await;
    let worktree_id = project.read_with(cx, |project, cx| {
        project.worktrees(cx).next().unwrap().read(cx).id()
    });
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    cx.update(|_, cx| {
            SettingsStore::update_global(cx, |settings, cx| {
                settings.update_user_settings(cx, |settings| {
                    settings.workspace.window_title_format = Some(
                        "${appName}${separator}${projectName}${separator}${fileStem}${separator}${filePath}"
                            .to_string(),
                    );
                })
            });
        });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("Zed — root1, root2"));

    let item = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new_in_worktree(
            1,
            "src/one.txt",
            worktree_id,
            cx,
        )])
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx)
    });
    cx.executor().run_until_parked();
    let expected_file_path = path!("/root1/src/one.txt");
    assert_eq!(
        cx.window_title().as_deref(),
        Some(format!("Zed — root1, root2 — one — {expected_file_path}").as_str())
    );
}

#[gpui::test]
async fn test_window_title_format_empty_project(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (_workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format = Some("${fileName}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("empty project"));
}

#[gpui::test]
async fn test_window_title_format_branch(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/root1"), json!({ ".git": {}, "a.txt": "" }))
        .await;
    fs.set_branch_name(Path::new(path!("/root1/.git")), Some("main"));
    let project = Project::test(fs.clone(), [path!("/root1").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format =
                    Some("${projectName}${separator}${branch}${separator}${fileName}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — main"));

    let item =
        cx.new(|cx| TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "a.txt", cx)]));
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx)
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — main — a.txt"));

    fs.set_branch_name(Path::new(path!("/root1/.git")), Some("feature"));
    cx.executor().run_until_parked();
    assert_eq!(
        cx.window_title().as_deref(),
        Some("root1 — feature — a.txt")
    );

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format =
                    Some("${projectName}${separator}${fileName}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — a.txt"));

    fs.set_branch_name(Path::new(path!("/root1/.git")), Some("other"));
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — a.txt"));
}

#[gpui::test]
async fn test_window_title_collab_indicator_remains_appended(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, ["root1".as_ref()], cx).await;
    project.update(cx, |project, _| project.mark_as_collab_for_testing());
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    let item = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "src/one.txt", cx)])
    });

    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx)
    });

    cx.update(|_, cx| {
        SettingsStore::update_global(cx, |settings, cx| {
            settings.update_user_settings(cx, |settings| {
                settings.workspace.window_title_format =
                    Some("${projectName}${separator}${fileName}".to_string());
            })
        });
    });
    cx.executor().run_until_parked();
    assert_eq!(cx.window_title().as_deref(), Some("root1 — one.txt ↙"));
}
