use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_prefer_focused_window(cx: &mut gpui::TestAppContext) {
    let app_state = init_test(cx);
    let paths = [PathBuf::from(path!("/dir/document.txt"))];

    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/dir"),
            json!({
                "document.txt": "Some of the documentation's content."
            }),
        )
        .await;

    let project_a = Project::test(app_state.fs.clone(), [path!("/dir").as_ref()], cx).await;
    let window_a = cx.add_window({
        let project = project_a.clone();
        |window, cx| MultiWorkspace::test_new(project, window, cx)
    });

    let project_b = Project::test(app_state.fs.clone(), [path!("/dir").as_ref()], cx).await;
    let window_b = cx.add_window({
        let project = project_b.clone();
        |window, cx| MultiWorkspace::test_new(project, window, cx)
    });

    let project_c = Project::test(app_state.fs.clone(), [path!("/dir").as_ref()], cx).await;
    let window_c = cx.add_window({
        let project = project_c.clone();
        |window, cx| MultiWorkspace::test_new(project, window, cx)
    });

    for window in [window_a, window_b, window_c] {
        let _ = cx.update_window(*window, |_, window, _| {
            window.activate_window();
        });

        cx.update(|cx| {
            let open_options = OpenOptions {
                wait: true,
                ..Default::default()
            };

            workspace::open_paths(&paths, app_state.clone(), open_options, cx)
        })
        .await
        .unwrap();

        cx.update_window(*window, |_, window, _| assert!(window.is_window_active()))
            .unwrap();

        let _ = window.read_with(cx, |multi_workspace, cx| {
            let pane = multi_workspace.workspace().read(cx).active_pane().read(cx);
            let project_path = pane.active_item().unwrap().project_path(cx).unwrap();

            assert_eq!(
                project_path.path.as_ref().as_std_path().to_str().unwrap(),
                path!("document.txt")
            )
        });
    }
}

#[gpui::test]
async fn test_open_paths_switches_to_best_workspace(cx: &mut TestAppContext) {
    let app_state = init_test(cx);

    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "dir1": {
                    "a.txt": "content a"
                },
                "dir2": {
                    "b.txt": "content b"
                },
                "dir3": {
                    "c.txt": "content c"
                }
            }),
        )
        .await;

    // Create a window with workspace 0 containing /dir1
    let project1 = Project::test(app_state.fs.clone(), [path!("/dir1").as_ref()], cx).await;

    let window = cx.add_window({
        let project = project1.clone();
        |window, cx| MultiWorkspace::test_new(project, window, cx)
    });
    window
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace.open_sidebar(cx);
        })
        .unwrap();

    cx.run_until_parked();
    assert_eq!(cx.windows().len(), 1, "Should start with 1 window");

    // Create workspace 2 with /dir2
    let project2 = Project::test(app_state.fs.clone(), [path!("/dir2").as_ref()], cx).await;
    let workspace2 = window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.test_add_workspace(project2.clone(), window, cx)
        })
        .unwrap();

    // Create workspace 3 with /dir3
    let project3 = Project::test(app_state.fs.clone(), [path!("/dir3").as_ref()], cx).await;
    let workspace3 = window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.test_add_workspace(project3.clone(), window, cx)
        })
        .unwrap();

    let workspace1 = window
        .read_with(cx, |multi_workspace, _| {
            multi_workspace.workspaces().next().unwrap().clone()
        })
        .unwrap();

    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.activate(workspace2.clone(), None, window, cx);
            multi_workspace.activate(workspace3.clone(), None, window, cx);
            // Switch back to workspace1 for test setup
            multi_workspace.activate(workspace1.clone(), None, window, cx);
            assert_eq!(multi_workspace.workspace(), &workspace1);
        })
        .unwrap();

    cx.run_until_parked();

    // Verify setup: 3 workspaces, workspace 0 active, still 1 window
    window
        .read_with(cx, |multi_workspace, _| {
            assert_eq!(multi_workspace.workspaces().count(), 3);
            assert_eq!(multi_workspace.workspace(), &workspace1);
        })
        .unwrap();
    assert_eq!(cx.windows().len(), 1);

    // Open a file in /dir3 - should switch to workspace 3 (not just "the other one")
    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/dir3/c.txt"))],
            app_state.clone(),
            OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();

    cx.run_until_parked();

    // Verify workspace 2 is active and file opened there
    window
        .read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace(),
                &workspace3,
                "Should have switched to workspace 3 which contains /dir3"
            );
            let active_item = multi_workspace
                .workspace()
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("Should have an active item");
            assert_eq!(active_item.tab_content_text(0, cx), "c.txt");
        })
        .unwrap();
    assert_eq!(cx.windows().len(), 1, "Should reuse existing window");

    // Open a file in /dir2 - should switch to workspace 2
    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/dir2/b.txt"))],
            app_state.clone(),
            OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();

    cx.run_until_parked();

    // Verify workspace 1 is active and file opened there
    window
        .read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace(),
                &workspace2,
                "Should have switched to workspace 2 which contains /dir2"
            );
            let active_item = multi_workspace
                .workspace()
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("Should have an active item");
            assert_eq!(active_item.tab_content_text(0, cx), "b.txt");
        })
        .unwrap();

    // Verify c.txt is still in workspace 3 (file opened in correct workspace, not active one)
    workspace3.read_with(cx, |workspace, cx| {
        let active_item = workspace
            .active_pane()
            .read(cx)
            .active_item()
            .expect("Workspace 2 should have an active item");
        assert_eq!(
            active_item.tab_content_text(0, cx),
            "c.txt",
            "c.txt should have been opened in workspace 3, not the active workspace"
        );
    });

    assert_eq!(cx.windows().len(), 1, "Should still have only 1 window");

    // Open a file in /dir1 - should switch back to workspace 0
    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/dir1/a.txt"))],
            app_state.clone(),
            OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();

    cx.run_until_parked();

    // Verify workspace 0 is active and file opened there
    window
        .read_with(cx, |multi_workspace, cx| {
            assert_eq!(
                multi_workspace.workspace(),
                &workspace1,
                "Should have switched back to workspace 0 which contains /dir1"
            );
            let active_item = multi_workspace
                .workspace()
                .read(cx)
                .active_pane()
                .read(cx)
                .active_item()
                .expect("Should have an active item");
            assert_eq!(active_item.tab_content_text(0, cx), "a.txt");
        })
        .unwrap();
    assert_eq!(cx.windows().len(), 1, "Should still have only 1 window");
}

#[gpui::test]
async fn test_open_paths_in_gitignored_dir_opens_new_workspace(cx: &mut TestAppContext) {
    let app_state = init_test(cx);

    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/project"),
            json!({
                ".git": {},
                ".gitignore": ".checkouts/\n",
                "src": {
                    "main.rs": "fn main() {}"
                },
                ".checkouts": {
                    "worktrees": {
                        "foo": {
                            "README.md": "hello"
                        }
                    }
                }
            }),
        )
        .await;

    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/project"))],
            app_state.clone(),
            workspace::OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);

    // Opening a directory inside a gitignored folder must not be treated
    // as contained by the open project: its contents were never scanned,
    // and it may be an independent checkout (e.g. a git worktree kept in
    // an ignored directory). It should become its own workspace root
    // instead.
    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/project/.checkouts/worktrees/foo"))],
            app_state.clone(),
            workspace::OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();
    cx.run_until_parked();

    let workspace_roots = cx.update(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .flat_map(|window| {
                let mut roots = Vec::new();
                if let Ok(multi_workspace) = window.read(cx) {
                    for workspace in multi_workspace.workspaces() {
                        roots.push(
                            workspace
                                .read(cx)
                                .worktrees(cx)
                                .map(|worktree| worktree.read(cx).abs_path().to_path_buf())
                                .collect::<Vec<_>>(),
                        );
                    }
                }
                roots
            })
            .collect::<Vec<_>>()
    });
    assert!(
        workspace_roots.contains(&vec![PathBuf::from(path!(
            "/project/.checkouts/worktrees/foo"
        ))]),
        "the gitignored directory should be the root of its own workspace, got {workspace_roots:?}"
    );
    assert!(
        workspace_roots.contains(&vec![PathBuf::from(path!("/project"))]),
        "the original project workspace should be unchanged, got {workspace_roots:?}"
    );
}
