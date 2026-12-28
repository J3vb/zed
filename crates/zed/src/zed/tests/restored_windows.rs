use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_startup_file_request_opens_after_the_session_is_restored(cx: &mut TestAppContext) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    let mut ready = cx.update(|cx| {
        crate::open_startup_request(request, app_state.clone(), futures::future::pending(), cx)
    });
    run_until_a_window_opens(cx);
    assert!((&mut ready).now_or_never().is_none());
    assert_eq!(
        startup_windows(cx)
            .into_iter()
            .map(|(roots, _)| roots)
            .collect::<Vec<_>>(),
        vec![vec![PathBuf::from(path!("/project"))]]
    );

    ready.await;
    cx.run_until_parked();
    assert_eq!(
        startup_windows(cx),
        vec![project_window_with(&[
            ("outside", false),
            ("project file", false)
        ])]
    );
}

#[gpui::test]
async fn test_startup_folder_request_does_not_join_an_open_window(cx: &mut TestAppContext) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({ "open": { "a.txt": "" }, "new": { "readme.txt": "readme" } }),
        )
        .await;
    open_test_workspace_paths(vec![PathBuf::from(path!("/open"))], app_state.clone(), cx).await;
    let (request, _cli) = cli_request(&[path!("/new")], cli::OpenBehavior::ExistingWindow);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (vec![PathBuf::from(path!("/new"))], Vec::new()),
            (vec![PathBuf::from(path!("/open"))], Vec::new()),
        ]
    );
}

#[gpui::test]
async fn test_startup_new_window_file_request_opens_beside_the_restored_session(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::AlwaysNew);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true)]),
            (
                vec![PathBuf::from(path!("/project/file.txt"))],
                vec![("project file".to_owned(), false)]
            ),
        ]
    );
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/project/file.txt"))]
    );
}

#[gpui::test]
async fn test_startup_reuse_window_file_request_does_not_replace_a_restored_window(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Reuse);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true)]),
            (
                vec![PathBuf::from(path!("/project/file.txt"))],
                vec![("project file".to_owned(), false)]
            ),
        ]
    );
}

#[gpui::test]
async fn test_startup_file_request_reopens_its_own_saved_window_with_its_unsaved_edits(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "project": { "file.txt": "project file" },
                "notes.txt": "notes",
            }),
        )
        .await;
    open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await;
    let notes_window = open_test_workspace_paths(
        vec![PathBuf::from(path!("/notes.txt"))],
        app_state.clone(),
        cx,
    )
    .await
    .window;
    notes_window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace
                .active_item_as::<Editor>(cx)
                .unwrap()
                .update(cx, |editor, cx| editor.insert("unsaved ", window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    let edited_notes = startup_windows(cx)
        .into_iter()
        .find(|(roots, _)| roots == &[PathBuf::from(path!("/notes.txt"))])
        .unwrap();
    assert!(edited_notes.1[0].1);
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = cli_request(&[path!("/notes.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![edited_notes, project_window_with(&[])]
    );
}

#[gpui::test]
async fn test_startup_folder_request_takes_its_project_out_of_a_restored_sidebar(
    cx: &mut TestAppContext,
) {
    use util::path_list::PathList;
    use workspace::{OpenMode, ProjectGroupKey};

    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({ "project": { "file.txt": "" }, "other": { "note.txt": "" } }),
        )
        .await;
    let window = open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await
    .window;
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.open_project(vec![path!("/other").into()], OpenMode::Add, window, cx)
        })
        .unwrap()
        .await
        .unwrap();
    window
        .update(cx, |multi_workspace, window, cx| {
            let project_workspace = multi_workspace
                .workspaces()
                .find(|workspace| {
                    workspace.read(cx).root_paths(cx) == [Arc::from(Path::new(path!("/project")))]
                })
                .unwrap()
                .clone();
            multi_workspace.activate(project_workspace, None, window, cx);
        })
        .unwrap();
    cx.run_until_parked();
    let project_key = ProjectGroupKey::new(None, PathList::new(&[path!("/project")]));
    let other_key = ProjectGroupKey::new(None, PathList::new(&[path!("/other")]));
    let sidebar_projects = |cx: &TestAppContext| {
        cx.windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .map(|window| {
                window
                    .read_with(cx, |multi_workspace, _| {
                        multi_workspace.project_group_keys()
                    })
                    .unwrap()
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(sidebar_projects(cx).len(), 1);
    assert!(sidebar_projects(cx)[0].contains(&project_key));
    assert!(sidebar_projects(cx)[0].contains(&other_key));
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = terminal_cli_request(&[path!("/other")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (vec![PathBuf::from(path!("/other"))], Vec::new()),
            (vec![PathBuf::from(path!("/project"))], Vec::new()),
        ]
    );
    let restored_sidebar = sidebar_projects(cx)
        .into_iter()
        .find(|projects| projects.contains(&project_key))
        .unwrap();
    assert_eq!(restored_sidebar, vec![project_key]);
}

#[gpui::test]
async fn test_startup_folder_request_opens_once_a_folder_that_a_saved_window_now_links_to(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/"),
        json!({ "target": { "file.txt": "" }, "old": { "note.txt": "" } }),
    )
    .await;
    open_test_workspace_paths(vec![PathBuf::from(path!("/target"))], app_state.clone(), cx).await;
    restart_startup_test_session(&app_state, cx).await;
    open_test_workspace_paths(vec![PathBuf::from(path!("/old"))], app_state.clone(), cx).await;
    restart_startup_test_session(&app_state, cx).await;
    fs.remove_dir(
        Path::new(path!("/old")),
        fs::RemoveOptions {
            recursive: true,
            ignore_if_not_exists: false,
        },
    )
    .await
    .unwrap();
    fs.create_symlink(Path::new(path!("/old")), PathBuf::from(path!("/target")))
        .await
        .unwrap();

    let (request, _cli) = cli_request(&[path!("/target")], cli::OpenBehavior::AlwaysNew);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(vec![PathBuf::from(path!("/target"))], Vec::new())]
    );
}

#[gpui::test]
async fn test_startup_folder_request_opens_once_a_folder_that_a_saved_window_now_lies_inside(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/"),
        json!({
            "target": { "file.txt": "", "sub": { "inner.txt": "" } },
            "old": { "note.txt": "" },
        }),
    )
    .await;
    let target_window =
        open_test_workspace_paths(vec![PathBuf::from(path!("/target"))], app_state.clone(), cx)
            .await
            .window;
    add_unsaved_buffer(target_window, "target draft", cx).await;
    restart_startup_test_session(&app_state, cx).await;
    open_test_workspace_paths(
        vec![
            PathBuf::from(path!("/old")),
            PathBuf::from(path!("/target/sub")),
        ],
        app_state.clone(),
        cx,
    )
    .await;
    restart_startup_test_session(&app_state, cx).await;
    fs.remove_dir(
        Path::new(path!("/old")),
        fs::RemoveOptions {
            recursive: true,
            ignore_if_not_exists: false,
        },
    )
    .await
    .unwrap();
    fs.create_symlink(Path::new(path!("/old")), PathBuf::from(path!("/target")))
        .await
        .unwrap();

    let (request, _cli) = cli_request(&[path!("/target")], cli::OpenBehavior::AlwaysNew);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(
            vec![PathBuf::from(path!("/target"))],
            vec![("target draft".to_owned(), true)]
        )]
    );
}
