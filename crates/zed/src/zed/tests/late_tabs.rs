use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_quitting_while_a_window_is_still_restoring_keeps_it_in_the_session_with_its_tabs(
    cx: &mut TestAppContext,
) {
    let (app_state, _) = start_with_a_project_window_that_is_still_restoring(cx).await;
    quit_without_finishing_restores(cx).await;
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = cli_request(&[], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;
    assert_eq!(
        project_windows(cx),
        vec![vec![("project file".to_owned(), false)]]
    );
}

#[gpui::test]
async fn test_tab_opened_in_a_window_that_is_still_restoring_is_kept(cx: &mut TestAppContext) {
    let (_app_state, project_window) =
        start_with_a_project_window_that_is_still_restoring(cx).await;
    open_tab_with_text(project_window, "opened meanwhile", cx);
    cx.run_until_parked();

    let mut texts = project_windows(cx)
        .into_iter()
        .flatten()
        .map(|(text, _)| text)
        .collect::<Vec<_>>();
    texts.sort();
    assert_eq!(texts, vec!["opened meanwhile", "project file"]);
}

#[gpui::test]
async fn test_plain_start_does_not_keep_tabs_opened_while_its_window_is_restoring(
    cx: &mut TestAppContext,
) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let restore = cx.spawn({
        let app_state = app_state.clone();
        async move |mut cx| crate::restore_or_create_workspace(app_state, &mut cx).await
    });
    run_until_a_window_opens(cx);
    let project_window = cx.windows()[0].downcast::<MultiWorkspace>().unwrap();
    open_tab_with_text(project_window, "opened meanwhile", cx);
    restore.await.unwrap();
    cx.run_until_parked();

    assert_eq!(
        project_windows(cx),
        vec![vec![("project file".to_owned(), false)]]
    );
}

#[gpui::test]
async fn test_tab_opened_in_a_window_without_folders_that_is_still_restoring_is_kept(
    cx: &mut TestAppContext,
) {
    let app_state = save_session_without_folders(cx).await;
    let window = start_until_a_window_is_restoring(&app_state, cx).await;
    assert_eq!(window_contents(window.into(), cx), (Vec::new(), Vec::new()));
    open_tab_with_text(window, "opened meanwhile", cx);
    cx.run_until_parked();

    let mut texts = window_contents(window.into(), cx)
        .1
        .into_iter()
        .map(|(text, _)| text)
        .collect::<Vec<_>>();
    texts.sort();
    assert_eq!(texts, vec!["UNSAVED", "opened meanwhile"]);
}

#[gpui::test]
async fn test_tab_in_use_in_a_window_that_is_still_restoring_stays_active(cx: &mut TestAppContext) {
    let (_app_state, project_window) =
        start_with_a_project_window_that_is_still_restoring(cx).await;
    open_tab_with_text(project_window, "in use", cx);
    open_tab_with_text(project_window, "opened later", cx);
    project_window
        .update(cx, |multi_workspace, window, cx| {
            let pane = multi_workspace.workspace().read(cx).active_pane().clone();
            pane.update(cx, |pane, cx| pane.activate_item(0, true, true, window, cx));
        })
        .unwrap();
    cx.run_until_parked();

    let tabs = project_windows(cx)
        .into_iter()
        .flatten()
        .map(|(text, _)| text)
        .collect::<Vec<_>>();
    assert_eq!(tabs, vec!["in use", "opened later", "project file"]);
    let active_tab = project_window
        .read_with(cx, |multi_workspace, cx| {
            let active_editor = multi_workspace
                .workspace()
                .read(cx)
                .active_item_as::<Editor>(cx)?;
            Some(active_editor.read(cx).text(cx))
        })
        .unwrap();
    assert_eq!(active_tab.as_deref(), Some("in use"));
}

#[gpui::test(iterations = 10)]
async fn test_file_requested_in_a_window_that_is_still_restoring_gets_one_tab(
    cx: &mut TestAppContext,
) {
    let (app_state, _) = start_with_a_project_window_that_is_still_restoring(cx).await;
    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| crate::handle_open_request(request, app_state.clone(), cx));
    cx.run_until_parked();

    assert_eq!(
        project_windows(cx),
        vec![vec![("project file".to_owned(), false)]]
    );
}

#[gpui::test]
async fn test_window_whose_restore_was_cancelled_is_saved_as_it_is(cx: &mut TestAppContext) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let saved = crate::restorable_workspaces(&mut cx.to_async(), &app_state)
        .await
        .unwrap()
        .remove(0)
        .active_workspace;
    let opening =
        cx.update(|cx| workspace::open_saved_workspace(&saved, app_state.clone(), true, cx));
    run_until_a_window_opens(cx);
    let window = cx.windows()[0].downcast::<MultiWorkspace>().unwrap();
    let is_restoring = |cx: &TestAppContext| {
        window
            .read_with(cx, |multi_workspace, cx| {
                multi_workspace.workspace().read(cx).is_restoring()
            })
            .unwrap()
    };
    assert!(is_restoring(cx));

    drop(opening);
    cx.run_until_parked();
    assert!(!is_restoring(cx));

    quit_without_finishing_restores(cx).await;
    open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await;
    assert_eq!(project_windows(cx), vec![Vec::new()]);
}

#[gpui::test(iterations = 20)]
async fn test_file_requested_in_a_window_that_is_still_restoring_leaves_pinned_tabs_in_place(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "project": { "file.txt": "project file", "second.txt": "second" },
                "outside.txt": "outside",
            }),
        )
        .await;
    let window = open_test_workspace_paths(
        vec![
            PathBuf::from(path!("/project")),
            PathBuf::from(path!("/project/file.txt")),
            PathBuf::from(path!("/project/second.txt")),
        ],
        app_state.clone(),
        cx,
    )
    .await
    .window;
    let tabs_and_pinned_count = |window: WindowHandle<MultiWorkspace>, cx: &TestAppContext| {
        window
            .read_with(cx, |multi_workspace, cx| {
                let pane = multi_workspace.workspace().read(cx).active_pane().read(cx);
                let tabs = pane
                    .items()
                    .filter_map(|item| item.downcast::<Editor>())
                    .map(|editor| editor.read(cx).text(cx))
                    .collect::<Vec<_>>();
                (tabs, pane.pinned_count())
            })
            .unwrap()
    };
    window
        .update(cx, |multi_workspace, _, cx| {
            let pane = multi_workspace.workspace().read(cx).active_pane().clone();
            pane.update(cx, |pane, _| pane.set_pinned_count(1));
        })
        .unwrap();
    cx.run_until_parked();
    let saved_tabs = tabs_and_pinned_count(window, cx);
    assert_eq!(saved_tabs.0.len(), 2);
    let pinned_file = if saved_tabs.0[0] == "project file" {
        path!("/project/file.txt")
    } else {
        path!("/project/second.txt")
    };
    restart_startup_test_session(&app_state, cx).await;

    let project_window = start_until_the_project_window_is_restoring(&app_state, cx).await;
    let (request, _cli) = cli_request(&[pinned_file], cli::OpenBehavior::Default);
    cx.update(|cx| crate::handle_open_request(request, app_state.clone(), cx));
    cx.run_until_parked();

    assert_eq!(tabs_and_pinned_count(project_window, cx), saved_tabs);
}

#[gpui::test]
async fn test_quitting_while_a_window_is_still_restoring_keeps_what_was_made_in_it(
    cx: &mut TestAppContext,
) {
    let (app_state, project_window) = start_with_a_project_window_that_is_still_restoring(cx).await;
    project_window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let buffer = project.update(cx, |project, cx| {
                    project.create_local_buffer("", None, false, cx)
                });
                let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
                editor.update(cx, |editor, cx| editor.insert("new draft", window, cx));
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
        })
        .unwrap();
    quit_without_finishing_restores(cx).await;
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = cli_request(&[], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;
    assert_eq!(
        project_windows(cx),
        vec![vec![
            ("new draft".to_owned(), true),
            ("project file".to_owned(), false)
        ]]
    );
}

#[gpui::test(iterations = 30)]
async fn test_draft_made_in_a_window_that_is_still_restoring_is_kept_without_another_save(
    cx: &mut TestAppContext,
) {
    let (app_state, project_window) = start_with_a_project_window_that_is_still_restoring(cx).await;
    project_window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let buffer = project.update(cx, |project, cx| {
                    project.create_local_buffer("", None, false, cx)
                });
                let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
                editor.update(cx, |editor, cx| editor.insert("new draft", window, cx));
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
        })
        .unwrap();
    cx.run_until_parked();
    for window in cx.windows() {
        VisualTestContext::from_window(window, cx).deactivate_window();
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
    cx.run_until_parked();
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = cli_request(&[], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;
    let drafts = project_windows(cx)
        .into_iter()
        .flatten()
        .filter(|(_, is_dirty)| *is_dirty)
        .collect::<Vec<_>>();
    assert_eq!(drafts, vec![("new draft".to_owned(), true)]);
}

async fn quit_without_finishing_restores(cx: &mut TestAppContext) {
    let mut flushes = Vec::new();
    for window in cx.windows() {
        let window = window.downcast::<MultiWorkspace>().unwrap();
        flushes.extend(
            window
                .update(cx, |multi_workspace, window, cx| {
                    let mut flushes = multi_workspace
                        .workspaces()
                        .map(|workspace| {
                            workspace.update(cx, |workspace, cx| {
                                workspace.flush_serialization(window, cx)
                            })
                        })
                        .collect::<Vec<_>>();
                    flushes.push(multi_workspace.flush_serialization(cx));
                    window.remove_window();
                    flushes
                })
                .unwrap(),
        );
    }
    futures::future::join_all(flushes).await;
    cx.run_until_parked();
}
