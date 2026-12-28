use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_open_paths(cx: &mut TestAppContext) {
    let app_state = init_test(cx);

    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "dir1": {
                    "a.txt": ""
                },
                "dir2": {
                    "b.txt": ""
                },
                "dir3": {
                    "c.txt": ""
                },
                "d.txt": ""
            }),
        )
        .await;

    cx.update(|cx| {
        open_paths(
            &[PathBuf::from(path!("/dir1/"))],
            app_state,
            workspace::OpenOptions::default(),
            cx,
        )
    })
    .await
    .unwrap();
    cx.run_until_parked();
    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    let window = cx.update(|cx| cx.windows()[0].downcast::<MultiWorkspace>().unwrap());
    let workspace = window
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    #[track_caller]
    fn assert_project_panel_selection(
        workspace: &Workspace,
        expected_worktree_path: &Path,
        expected_entry_path: &RelPath,
        cx: &App,
    ) {
        let project_panel = [
            workspace.left_dock().read(cx).panel::<ProjectPanel>(),
            workspace.right_dock().read(cx).panel::<ProjectPanel>(),
            workspace.bottom_dock().read(cx).panel::<ProjectPanel>(),
        ]
        .into_iter()
        .find_map(std::convert::identity)
        .expect("found no project panels")
        .read(cx);
        let (selected_worktree, selected_entry) = project_panel
            .selected_entry(cx)
            .expect("project panel should have a selected entry");
        assert_eq!(
            selected_worktree.abs_path().as_ref(),
            expected_worktree_path,
            "Unexpected project panel selected worktree path"
        );
        assert_eq!(
            selected_entry.path.as_ref(),
            expected_entry_path,
            "Unexpected project panel selected entry path"
        );
    }

    // Open a file within an existing worktree.
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.open_paths(
                    vec![path!("/dir1/a.txt").into()],
                    OpenOptions {
                        visible: Some(OpenVisible::All),
                        ..Default::default()
                    },
                    None,
                    window,
                    cx,
                )
            })
        })
        .unwrap()
        .await;
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert_project_panel_selection(workspace, Path::new(path!("/dir1")), rel_path("a.txt"), cx);
        assert_eq!(
            workspace
                .active_pane()
                .read(cx)
                .active_item()
                .unwrap()
                .act_as::<Editor>(cx)
                .unwrap()
                .read(cx)
                .title(cx),
            "a.txt"
        );
    });

    // Open a file outside of any existing worktree.
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.open_paths(
                    vec![path!("/dir2/b.txt").into()],
                    OpenOptions {
                        visible: Some(OpenVisible::All),
                        ..Default::default()
                    },
                    None,
                    window,
                    cx,
                )
            })
        })
        .unwrap()
        .await;
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert_project_panel_selection(
            workspace,
            Path::new(path!("/dir2/b.txt")),
            rel_path(""),
            cx,
        );
        let worktree_roots = workspace
            .worktrees(cx)
            .map(|w| w.read(cx).as_local().unwrap().abs_path().as_ref())
            .collect::<HashSet<_>>();
        assert_eq!(
            worktree_roots,
            vec![path!("/dir1"), path!("/dir2/b.txt")]
                .into_iter()
                .map(Path::new)
                .collect(),
        );
        assert_eq!(
            workspace
                .active_pane()
                .read(cx)
                .active_item()
                .unwrap()
                .act_as::<Editor>(cx)
                .unwrap()
                .read(cx)
                .title(cx),
            "b.txt"
        );
    });

    // Ensure opening a directory and one of its children only adds one worktree.
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.open_paths(
                    vec![path!("/dir3").into(), path!("/dir3/c.txt").into()],
                    OpenOptions {
                        visible: Some(OpenVisible::All),
                        ..Default::default()
                    },
                    None,
                    window,
                    cx,
                )
            })
        })
        .unwrap()
        .await;
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert_project_panel_selection(workspace, Path::new(path!("/dir3")), rel_path("c.txt"), cx);
        let worktree_roots = workspace
            .worktrees(cx)
            .map(|w| w.read(cx).as_local().unwrap().abs_path().as_ref())
            .collect::<HashSet<_>>();
        assert_eq!(
            worktree_roots,
            vec![path!("/dir1"), path!("/dir2/b.txt"), path!("/dir3")]
                .into_iter()
                .map(Path::new)
                .collect(),
        );
        assert_eq!(
            workspace
                .active_pane()
                .read(cx)
                .active_item()
                .unwrap()
                .act_as::<Editor>(cx)
                .unwrap()
                .read(cx)
                .title(cx),
            "c.txt"
        );
    });

    // Ensure opening invisibly a file outside an existing worktree adds a new, invisible worktree.
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.open_paths(
                    vec![path!("/d.txt").into()],
                    OpenOptions {
                        visible: Some(OpenVisible::None),
                        ..Default::default()
                    },
                    None,
                    window,
                    cx,
                )
            })
        })
        .unwrap()
        .await;
    cx.run_until_parked();
    cx.read(|cx| {
        let workspace = workspace.read(cx);
        assert_project_panel_selection(workspace, Path::new(path!("/d.txt")), rel_path(""), cx);
        let worktree_roots = workspace
            .worktrees(cx)
            .map(|w| w.read(cx).as_local().unwrap().abs_path().as_ref())
            .collect::<HashSet<_>>();
        assert_eq!(
            worktree_roots,
            vec![
                path!("/dir1"),
                path!("/dir2/b.txt"),
                path!("/dir3"),
                path!("/d.txt")
            ]
            .into_iter()
            .map(Path::new)
            .collect(),
        );

        let visible_worktree_roots = workspace
            .visible_worktrees(cx)
            .map(|w| w.read(cx).as_local().unwrap().abs_path().as_ref())
            .collect::<HashSet<_>>();
        assert_eq!(
            visible_worktree_roots,
            vec![path!("/dir1"), path!("/dir2/b.txt"), path!("/dir3")]
                .into_iter()
                .map(Path::new)
                .collect(),
        );

        assert_eq!(
            workspace
                .active_pane()
                .read(cx)
                .active_item()
                .unwrap()
                .act_as::<Editor>(cx)
                .unwrap()
                .read(cx)
                .title(cx),
            "d.txt"
        );
    });
}

#[gpui::test]
async fn test_opening_excluded_paths(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    cx.update(|cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |project_settings| {
                project_settings.project.worktree.file_scan_exclusions =
                    Some(SplicingVec::from(vec![
                        "excluded_dir".to_string(),
                        "**/.git".to_string(),
                    ]));
            });
        });
    });
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/root"),
            json!({
                ".gitignore": "ignored_dir\n",
                ".git": {
                    "HEAD": "ref: refs/heads/main",
                },
                "regular_dir": {
                    "file": "regular file contents",
                },
                "ignored_dir": {
                    "ignored_subdir": {
                        "file": "ignored subfile contents",
                    },
                    "file": "ignored file contents",
                },
                "excluded_dir": {
                    "file": "excluded file contents",
                    "ignored_subdir": {
                        "file": "ignored subfile contents",
                    },
                },
            }),
        )
        .await;

    let project = Project::test(app_state.fs.clone(), [path!("/root").as_ref()], cx).await;
    project.update(cx, |project, _cx| project.languages().add(markdown_lang()));
    let window = cx.add_window({
        let project = project.clone();
        |window, cx| MultiWorkspace::test_new(project, window, cx)
    });
    let workspace = window
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    let initial_entries = cx.read(|cx| workspace.file_project_paths(cx));
    let paths_to_open = [
        PathBuf::from(path!("/root/excluded_dir/file")),
        PathBuf::from(path!("/root/.git/HEAD")),
        PathBuf::from(path!("/root/excluded_dir/ignored_subdir")),
    ];
    let workspace::OpenResult {
        window: opened_workspace,
        opened_items: new_items,
        ..
    } = cx
        .update(|cx| {
            workspace::open_paths(
                &paths_to_open,
                app_state,
                workspace::OpenOptions::default(),
                cx,
            )
        })
        .await
        .unwrap();

    assert_eq!(
        opened_workspace
            .read_with(cx, |mw, _| mw.workspace().entity_id())
            .unwrap(),
        workspace.entity_id(),
        "Excluded files in subfolders of a workspace root should be opened in the workspace"
    );
    let mut opened_paths = cx.read(|cx| {
        assert_eq!(
            new_items.len(),
            paths_to_open.len(),
            "Expect to get the same number of opened items as submitted paths to open"
        );
        new_items
            .iter()
            .zip(paths_to_open.iter())
            .map(|(i, path)| {
                match i {
                    Some(Ok(i)) => Some(i.project_path(cx).map(|p| p.path)),
                    Some(Err(e)) => panic!("Excluded file {path:?} failed to open: {e:?}"),
                    None => None,
                }
                .flatten()
            })
            .collect::<Vec<_>>()
    });
    opened_paths.sort();
    assert_eq!(
        opened_paths,
        vec![
            None,
            Some(rel_path(".git/HEAD").into()),
            Some(rel_path("excluded_dir/file").into()),
        ],
        "Excluded files should get opened, excluded dir should not get opened"
    );

    let entries = cx.read(|cx| workspace.file_project_paths(cx));
    assert_eq!(
        initial_entries, entries,
        "Workspace entries should not change after opening excluded files and directories paths"
    );

    cx.read(|cx| {
                let pane = workspace.read(cx).active_pane().read(cx);
                let mut opened_buffer_paths = pane
                    .items()
                    .map(|i| {
                        i.project_path(cx)
                            .expect("all excluded files that got open should have a path")
                            .path
                    })
                    .collect::<Vec<_>>();
                opened_buffer_paths.sort();
                assert_eq!(
                    opened_buffer_paths,
                    vec![rel_path(".git/HEAD").into(), rel_path("excluded_dir/file").into()],
                    "Despite not being present in the worktrees, buffers for excluded files are opened and added to the pane"
                );
            });
}
