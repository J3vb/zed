use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_restored_project_groups_survive_workspace_key_change(cx: &mut TestAppContext) {
    use session::Session;
    use util::path_list::PathList;
    use workspace::{OpenMode, ProjectGroupKey};

    let app_state = init_test(cx);

    let fs = app_state.fs.clone();
    let fake_fs = fs.as_fake();
    fake_fs
        .insert_tree(path!("/root_a"), json!({ "file.txt": "" }))
        .await;
    fake_fs
        .insert_tree(path!("/root_b"), json!({ "file.txt": "" }))
        .await;
    fake_fs
        .insert_tree(path!("/root_c"), json!({ "file.txt": "" }))
        .await;
    fake_fs
        .insert_tree(path!("/root_d"), json!({ "other.txt": "" }))
        .await;

    let session_id = cx.read(|cx| app_state.session.read(cx).id().to_owned());

    // --- Phase 1: Build a multi-workspace with 3 project groups ---

    let workspace::OpenResult { window, .. } = cx
        .update(|cx| {
            workspace::Workspace::new_local(
                vec![path!("/root_a").into()],
                app_state.clone(),
                None,
                None,
                None,
                OpenMode::Activate,
                cx,
            )
        })
        .await
        .expect("failed to open workspace");

    window.update(cx, |mw, _, cx| mw.open_sidebar(cx)).unwrap();

    window
        .update(cx, |mw, window, cx| {
            mw.open_project(vec![path!("/root_b").into()], OpenMode::Add, window, cx)
        })
        .unwrap()
        .await
        .expect("failed to add root_b");

    window
        .update(cx, |mw, window, cx| {
            mw.open_project(vec![path!("/root_c").into()], OpenMode::Add, window, cx)
        })
        .unwrap()
        .await
        .expect("failed to add root_c");
    cx.run_until_parked();

    let key_b = ProjectGroupKey::new(None, PathList::new(&[path!("/root_b")]));
    let key_c = ProjectGroupKey::new(None, PathList::new(&[path!("/root_c")]));

    // Make root_a the active workspace so it's the one eagerly restored.
    window
        .update(cx, |mw, window, cx| {
            let workspace_a = mw
                .workspaces()
                .find(|ws| {
                    ws.read(cx)
                        .root_paths(cx)
                        .iter()
                        .any(|p| p.as_ref() == Path::new(path!("/root_a")))
                })
                .expect("workspace_a should exist")
                .clone();
            mw.activate(workspace_a, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();

    // --- Phase 2: Serialize, close, and restore ---

    flush_workspace_serialization(&window, cx).await;
    cx.run_until_parked();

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
        .expect("failed to restore workspace");
    cx.run_until_parked();

    let restored_windows: Vec<WindowHandle<MultiWorkspace>> = cx.read(|cx| {
        cx.windows()
            .into_iter()
            .filter_map(|w| w.downcast::<MultiWorkspace>())
            .collect()
    });
    assert_eq!(restored_windows.len(), 1);
    let restored = &restored_windows[0];

    // Verify the restored window has all 3 project groups.
    restored
        .read_with(cx, |mw, _cx| {
            let keys = mw.project_group_keys();
            assert_eq!(
                keys.len(),
                3,
                "restored window should have 3 groups; got {keys:?}"
            );
            assert!(keys.contains(&key_b), "should contain key_b");
            assert!(keys.contains(&key_c), "should contain key_c");
        })
        .unwrap();

    // --- Phase 3: Trigger a workspace key change and verify survival ---

    let active_project = restored
        .read_with(cx, |mw, cx| mw.workspace().read(cx).project().clone())
        .unwrap();

    active_project
        .update(cx, |project, cx| {
            project.find_or_create_worktree(path!("/root_d"), true, cx)
        })
        .await
        .expect("adding worktree should succeed");
    cx.run_until_parked();

    restored
        .read_with(cx, |mw, _cx| {
            let keys = mw.project_group_keys();
            assert!(
                keys.contains(&key_b),
                "restored group key_b should survive a workspace key change; got {keys:?}"
            );
            assert!(
                keys.contains(&key_c),
                "restored group key_c should survive a workspace key change; got {keys:?}"
            );
        })
        .unwrap();
}

#[gpui::test]
async fn test_close_project_removes_project_group(cx: &mut TestAppContext) {
    use util::path_list::PathList;
    use workspace::{OpenMode, ProjectGroupKey};

    let app_state = init_test(cx);
    app_state
        .fs
        .as_fake()
        .insert_tree(path!("/my-project"), json!({}))
        .await;

    let workspace::OpenResult { window, .. } = cx
        .update(|cx| {
            workspace::Workspace::new_local(
                vec![path!("/my-project").into()],
                app_state.clone(),
                None,
                None,
                None,
                OpenMode::Activate,
                cx,
            )
        })
        .await
        .unwrap();

    window.update(cx, |mw, _, cx| mw.open_sidebar(cx)).unwrap();
    cx.background_executor.run_until_parked();

    let project_key = ProjectGroupKey::new(None, PathList::new(&[path!("/my-project")]));
    let keys = window
        .read_with(cx, |mw, _| mw.project_group_keys())
        .unwrap();
    assert_eq!(
        keys,
        vec![project_key],
        "project group should exist before CloseProject: {keys:?}"
    );

    cx.dispatch_action(window.into(), CloseProject);

    let keys = window
        .read_with(cx, |mw, _| mw.project_group_keys())
        .unwrap();
    assert!(
        keys.is_empty(),
        "project group should be removed after CloseProject: {keys:?}"
    );
}

#[gpui::test]
async fn test_close_project_switches_to_neighbor_in_multi_project(cx: &mut TestAppContext) {
    use workspace::OpenMode;

    let app_state = init_test(cx);
    app_state
        .fs
        .as_fake()
        .insert_tree(path!("/project-a"), json!({}))
        .await;
    app_state
        .fs
        .as_fake()
        .insert_tree(path!("/project-b"), json!({}))
        .await;

    let workspace::OpenResult {
        window,
        workspace: workspace_a,
        ..
    } = cx
        .update(|cx| {
            workspace::Workspace::new_local(
                vec![path!("/project-a").into()],
                app_state.clone(),
                None,
                None,
                None,
                OpenMode::Activate,
                cx,
            )
        })
        .await
        .unwrap();

    let project_b = Project::test(app_state.fs.clone(), [Path::new("/project-b")], cx).await;

    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.test_add_workspace(project_b, window, cx);
        })
        .unwrap();
    cx.background_executor.run_until_parked();

    // Reactivate workspace A so we close it via CloseProject.
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.activate(workspace_a, None, window, cx);
        })
        .unwrap();
    cx.background_executor.run_until_parked();

    let keys_before = window
        .read_with(cx, |multi_workspace, _| {
            multi_workspace.project_group_keys()
        })
        .unwrap();
    assert_eq!(
        keys_before.len(),
        2,
        "should have 2 project groups before CloseProject: {keys_before:?}"
    );

    cx.dispatch_action(window.into(), CloseProject);
    cx.background_executor.run_until_parked();

    let keys_after = window
        .read_with(cx, |multi_workspace, _| {
            multi_workspace.project_group_keys()
        })
        .unwrap();
    assert_eq!(
        keys_after.len(),
        1,
        "one project group should remain after CloseProject: {keys_after:?}"
    );

    let active_paths = window
        .read_with(cx, |multi_workspace, cx| {
            multi_workspace.workspace().read(cx).root_paths(cx)
        })
        .unwrap();
    assert!(
        !active_paths.is_empty(),
        "active workspace should contain the remaining project, not be empty: {active_paths:?}"
    );
}
