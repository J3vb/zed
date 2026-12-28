use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_startup_request_opens_without_the_session_when_the_wait_is_over(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| {
        crate::open_startup_request(request, app_state.clone(), futures::future::ready(()), cx)
    })
    .await;
    cx.run_until_parked();

    assert_eq!(startup_windows(cx), vec![project_file_window()]);
}

#[gpui::test]
async fn test_startup_stops_restoring_a_window_that_has_not_opened_when_the_wait_ends(
    cx: &mut TestAppContext,
) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let outside_window = (
        vec![PathBuf::from(path!("/outside.txt"))],
        vec![("outside".to_owned(), false)],
    );
    let (end_the_wait, mut wait_ended) = mpsc::unbounded::<()>();
    let _restore_started = cx.update(|cx| {
        cx.observe_new::<Project>(move |_, _, _| {
            end_the_wait.unbounded_send(()).ok();
        })
    });
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| {
        crate::open_startup_request(
            request,
            app_state.clone(),
            async move {
                wait_ended.next().await;
            },
            cx,
        )
    })
    .await;
    cx.run_until_parked();
    assert_eq!(startup_windows(cx), vec![outside_window.clone()]);

    let (request, _cli) = cli_request(&[], cli::OpenBehavior::ExistingWindow);
    cx.update(|cx| crate::handle_open_request(request, app_state.clone(), cx));
    cx.run_until_parked();
    assert_eq!(
        startup_windows(cx),
        vec![
            outside_window,
            project_window_with(&[("project file", false)])
        ]
    );
}

#[gpui::test]
async fn test_startup_finishes_only_the_window_it_is_restoring_when_the_wait_ends(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "other": { "note.txt": "note" },
                "project": { "file.txt": "project file" },
                "outside.txt": "outside",
            }),
        )
        .await;
    for (root, file) in [
        (path!("/other"), path!("/other/note.txt")),
        (path!("/project"), path!("/project/file.txt")),
    ] {
        open_test_workspace_paths(
            vec![PathBuf::from(root), PathBuf::from(file)],
            app_state.clone(),
            cx,
        )
        .await;
    }
    restart_startup_test_session(&app_state, cx).await;

    let (end_the_wait, mut wait_ended) = mpsc::unbounded::<()>();
    let _window_opened = cx.update(|cx| {
        cx.observe_new::<MultiWorkspace>(move |_, _, _| {
            end_the_wait.unbounded_send(()).ok();
        })
    });
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| {
        crate::open_startup_request(
            request,
            app_state.clone(),
            async move {
                wait_ended.next().await;
            },
            cx,
        )
    })
    .await;
    let windows = cx.windows();
    assert_eq!(windows.len(), 1);
    assert_eq!(cx.read(|cx| cx.active_window()), Some(windows[0]));
    let restored_roots = window_contents(windows[0], cx).0;
    let restored_tab = if restored_roots == [PathBuf::from(path!("/other"))] {
        "note"
    } else {
        "project file"
    };

    cx.run_until_parked();
    let mut expected_windows = vec![
        (restored_roots, vec![(restored_tab.to_owned(), false)]),
        (
            vec![PathBuf::from(path!("/outside.txt"))],
            vec![("outside".to_owned(), false)],
        ),
    ];
    expected_windows.sort();
    assert_eq!(startup_windows(cx), expected_windows);
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/outside.txt"))]
    );
}

#[gpui::test]
async fn test_startup_wait_request_opens_without_the_session(cx: &mut TestAppContext) {
    let app_state = save_project_and_other_session(cx).await;
    let mut request = cli_open_request(
        &[path!("/outside.txt")],
        &[],
        cli::OpenBehavior::Default,
        None,
    );
    if let cli::CliRequest::Open { wait, .. } = &mut request {
        *wait = true;
    }
    let (request, _cli) = cli_connection(request);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(
            vec![PathBuf::from(path!("/outside.txt"))],
            vec![("outside".to_owned(), false)]
        )]
    );
}

#[gpui::test]
async fn test_startup_request_for_a_linked_worktree_leaves_its_repository_to_the_request(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/"),
        json!({
            "repo": { ".git": {}, "file.txt": "" },
            "other": { "note.txt": "" },
        }),
    )
    .await;
    fs.add_linked_worktree_for_repo(
        Path::new(path!("/repo/.git")),
        false,
        git::repository::Worktree {
            path: PathBuf::from(path!("/repo-wt")),
            ref_name: Some("refs/heads/wt".into()),
            sha: "aaa".into(),
            is_main: false,
            is_bare: false,
        },
    )
    .await;
    for root in [path!("/other"), path!("/repo")] {
        open_test_workspace_paths(vec![PathBuf::from(root)], app_state.clone(), cx).await;
    }
    restart_startup_test_session(&app_state, cx).await;

    let (request, _cli) = terminal_cli_request(&[path!("/repo-wt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (vec![PathBuf::from(path!("/other"))], Vec::new()),
            (vec![PathBuf::from(path!("/repo-wt"))], Vec::new()),
        ]
    );
}

#[gpui::test]
async fn test_startup_request_is_handled_as_before_when_the_wait_ends_before_it_is_prepared(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({ "open": { "a.txt": "" }, "outside.txt": "outside" }),
        )
        .await;
    open_test_workspace_paths(vec![PathBuf::from(path!("/open"))], app_state.clone(), cx).await;
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| {
        crate::open_startup_request(request, app_state.clone(), futures::future::ready(()), cx)
    })
    .await;
    cx.run_until_parked();

    assert_eq!(
        startup_windows(cx),
        vec![(
            vec![PathBuf::from(path!("/open"))],
            vec![("outside".to_owned(), false)]
        )]
    );
}

#[gpui::test]
async fn test_startup_finishes_a_window_restored_through_a_link_when_the_wait_ends(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/"),
        json!({
            "target": { "file.txt": "target file" },
            "old": { "note.txt": "" },
            "outside.txt": "outside",
        }),
    )
    .await;
    open_test_workspace_paths(
        vec![
            PathBuf::from(path!("/target")),
            PathBuf::from(path!("/target/file.txt")),
        ],
        app_state.clone(),
        cx,
    )
    .await;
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

    let (end_the_wait, mut wait_ended) = mpsc::unbounded::<()>();
    let _window_opened = cx.update(|cx| {
        cx.observe_new::<MultiWorkspace>(move |_, _, _| {
            end_the_wait.unbounded_send(()).ok();
        })
    });
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    cx.update(|cx| {
        crate::open_startup_request(
            request,
            app_state.clone(),
            async move {
                wait_ended.next().await;
            },
            cx,
        )
    })
    .await;
    cx.run_until_parked();

    assert_eq!(
        startup_windows(cx),
        vec![
            (
                vec![PathBuf::from(path!("/outside.txt"))],
                vec![("outside".to_owned(), false)]
            ),
            (
                vec![PathBuf::from(path!("/target"))],
                vec![("target file".to_owned(), false)]
            ),
        ]
    );
}
