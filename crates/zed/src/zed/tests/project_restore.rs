use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_quit_preserves_focused_workspace_for_restore(cx: &mut TestAppContext) {
    use session::Session;
    use workspace::{OpenMode, Workspace};

    let app_state = init_test(cx);
    cx.update(init);

    let dir1 = path!("/dir1");
    let dir2 = path!("/dir2");

    let fs = app_state.fs.clone();
    let fake_fs = fs.as_fake();
    fake_fs.insert_tree(dir1, json!({})).await;
    fake_fs.insert_tree(dir2, json!({})).await;

    let session_id = cx.read(|cx| app_state.session.read(cx).id().to_owned());

    // Window with two retained workspaces: dir1 added first, dir2 second.
    let workspace::OpenResult { window, .. } = cx
        .update(|cx| {
            Workspace::new_local(
                vec![dir1.into()],
                app_state.clone(),
                None,
                None,
                None,
                OpenMode::Activate,
                cx,
            )
        })
        .await
        .expect("failed to open first workspace");

    window
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace.open_sidebar(cx);
        })
        .unwrap();

    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.open_project(vec![dir2.into()], OpenMode::Activate, window, cx)
        })
        .unwrap()
        .await
        .expect("failed to open second workspace");
    cx.run_until_parked();

    // Focus dir1 (the first workspace). dir2 was activated last when it was
    // opened and is iterated last by the quit-time close-prompt loop, so
    // without the fix the persisted active workspace gets clobbered to dir2.
    window
        .update(cx, |multi_workspace, window, cx| {
            let workspace = multi_workspace.workspaces().next().unwrap().clone();
            multi_workspace.activate(workspace, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    window
        .read_with(cx, |mw, cx| {
            assert!(
                mw.workspace()
                    .read(cx)
                    .root_paths(cx)
                    .iter()
                    .any(|p| p.as_ref() == Path::new(dir1)),
                "dir1 should be the focused workspace before quitting"
            );
        })
        .unwrap();

    // Quit. With no dirty items there are no save prompts, so the quit flow
    // runs the prepare_to_close loop and then flushes serialization. cx.quit() is
    // a no-op in tests, so the window stays around for inspection.
    cx.dispatch_action(*window, Quit);
    cx.run_until_parked();

    window
        .read_with(cx, |mw, cx| {
            let active = mw.workspace().read(cx).root_paths(cx);
            assert!(
                active.iter().any(|p| p.as_ref() == Path::new(dir1)),
                "quitting must not change which workspace is focused"
            );
            assert!(
                !active.iter().any(|p| p.as_ref() == Path::new(dir2)),
                "dir2 must not become the focused workspace after quitting"
            );
        })
        .unwrap();

    // Simulate a fresh launch and verify dir1 is restored as the active
    // workspace rather than dir2 (or an empty window).
    window
        .update(cx, |_, window, _| window.remove_window())
        .unwrap();
    cx.run_until_parked();

    cx.update(|cx| {
        app_state.session.update(cx, |app_session, _cx| {
            app_session
                .replace_session_for_test(Session::test_with_old_session(session_id.clone()));
        });
    });

    let mut async_cx = cx.to_async();
    crate::restore_or_create_workspace(app_state.clone(), &mut async_cx)
        .await
        .expect("failed to restore workspaces");
    cx.run_until_parked();

    let restored_windows: Vec<WindowHandle<MultiWorkspace>> = cx.read(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .collect()
    });
    assert_eq!(restored_windows.len(), 1);

    restored_windows[0]
        .read_with(cx, |mw, cx| {
            let active = mw.workspace().read(cx).root_paths(cx);
            assert!(
                active.iter().any(|p| p.as_ref() == Path::new(dir1)),
                "the focused workspace (dir1) must be restored as active"
            );
            assert!(
                !active.iter().any(|p| p.as_ref() == Path::new(dir2)),
                "dir2 must not be restored as the active workspace"
            );
        })
        .unwrap();
}

#[gpui::test]
async fn test_reload_restores_project_windows_and_tabs(cx: &mut TestAppContext) {
    use session::Session;

    let app_state = init_test(cx);
    cx.update(init);

    let first_dir = format!("reload-restore-{}", uuid::Uuid::new_v4());
    let second_dir = format!("reload-restore-{}", uuid::Uuid::new_v4());
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                first_dir.clone(): {
                    "a.txt": "a",
                    "b.txt": "b"
                },
                second_dir.clone(): {
                    "c.txt": "c",
                    "d.txt": "d"
                }
            }),
        )
        .await;
    let mut first_dir = PathBuf::from(path!("/")).join(first_dir);
    let mut second_dir = PathBuf::from(path!("/")).join(second_dir);
    if second_dir < first_dir {
        std::mem::swap(&mut first_dir, &mut second_dir);
    }

    let session_id = cx.read(|cx| app_state.session.read(cx).id().to_owned());
    let first_window = open_test_project_window_with_tabs(
        &app_state,
        &first_dir,
        &[rel_path("a.txt"), rel_path("b.txt")],
        cx,
    )
    .await;
    let second_window = open_test_project_window_with_tabs(
        &app_state,
        &second_dir,
        &[rel_path("c.txt"), rel_path("d.txt")],
        cx,
    )
    .await;

    let restart = cx.expect_restart();
    cx.update(workspace::reload);
    let (restart_path, restart_arguments) = restart.await.expect("restart was not requested");
    assert_eq!(restart_path, None);
    assert!(restart_arguments.is_empty());

    let database = cx.update(|cx| workspace::WorkspaceDb::global(cx));
    let locations = workspace::last_session_workspace_locations(
        &database,
        &session_id,
        None,
        app_state.fs.as_ref(),
    )
    .await
    .expect("failed to read session workspaces");
    assert_eq!(locations.len(), 2);

    for window in [first_window, second_window] {
        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("workspace window was closed");
    }
    cx.run_until_parked();

    cx.update(|cx| {
        app_state.session.update(cx, |app_session, _cx| {
            app_session
                .replace_session_for_test(Session::test_with_old_session(session_id.clone()));
        });
    });

    let mut async_cx = cx.to_async();
    crate::restore_or_create_workspace(app_state.clone(), &mut async_cx)
        .await
        .expect("failed to restore workspaces");
    cx.run_until_parked();

    let mut restored_tabs = cx.read(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .map(|window| {
                window
                    .read_with(cx, |multi_workspace, cx| {
                        let workspace = multi_workspace.workspace().read(cx);
                        let root_path = workspace
                            .root_paths(cx)
                            .into_iter()
                            .next()
                            .expect("restored project should have a root path")
                            .as_ref()
                            .to_path_buf();
                        let tab_paths = workspace
                            .active_pane()
                            .read(cx)
                            .items()
                            .map(|item| {
                                item.project_path(cx)
                                    .expect("restored tab should have a project path")
                                    .path
                            })
                            .collect::<Vec<_>>();
                        (root_path, tab_paths)
                    })
                    .expect("restored workspace window was closed")
            })
            .collect::<Vec<_>>()
    });
    restored_tabs.sort_by(|left, right| left.0.cmp(&right.0));

    assert_eq!(
        restored_tabs,
        vec![
            (
                first_dir,
                vec![rel_path("a.txt").into(), rel_path("b.txt").into()]
            ),
            (
                second_dir,
                vec![rel_path("c.txt").into(), rel_path("d.txt").into()]
            ),
        ]
    );
}
