use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_startup_file_request_from_a_terminal_opens_in_its_own_window_with_its_environment(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) =
        terminal_cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true)]),
            project_file_window(),
        ]
    );
    assert_eq!(
        cli_environment_of(path!("/project/file.txt"), cx),
        Some("cli".to_owned())
    );
    assert_eq!(cli_environment_of(path!("/project"), cx), None);
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/project/file.txt"))]
    );
}

#[gpui::test]
async fn test_startup_file_request_restores_local_windows_only(
    cx: &mut TestAppContext,
    server_cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    server_cx.update(|cx| {
        release_channel::init(Version::new(0, 0, 0), cx);
        HeadlessProject::init(cx);
    });
    let remote_fs = FakeFs::new(server_cx.executor());
    remote_fs.insert_tree(path!("/remote"), json!({})).await;
    let (connection_options, server_session, connect_guard) =
        RemoteClient::fake_server(cx, server_cx);
    let _headless = server_cx.new(|cx| {
        HeadlessProject::new(
            HeadlessAppState {
                session: server_session.clone(),
                fs: remote_fs,
                http_client: Arc::new(BlockedHttpClient),
                managed_resources: HeadlessProject::create_managed_resources(server_session, cx),
                languages: Arc::new(LanguageRegistry::new(cx.background_executor().clone())),
                extension_host_proxy: Arc::new(ExtensionHostProxy::new()),
                startup_time: std::time::Instant::now(),
            },
            false,
            cx,
        )
    });
    drop(connect_guard);
    recent_projects::open_remote_project(
        connection_options,
        vec![PathBuf::from(path!("/remote"))],
        app_state.clone(),
        OpenOptions::default(),
        &mut cx.to_async(),
    )
    .await
    .unwrap();
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({ "project": { "file.txt": "project file" } }),
        )
        .await;
    open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await;
    restart_startup_test_session(&app_state, cx).await;
    cx.executor().advance_clock(Duration::from_millis(50));
    cx.run_until_parked();
    let saved = crate::restorable_workspaces(&mut cx.to_async(), &app_state)
        .await
        .unwrap();
    assert_eq!(saved.len(), 2);

    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![project_window_with(&[("project file", false)])]
    );
    assert!(!cx.has_pending_prompt());
}

#[gpui::test]
async fn test_startup_stops_holding_later_requests_behind_a_silent_cli(cx: &mut TestAppContext) {
    let app_state = init_startup_test(cx).await;
    let (cli_requests, cli_receiver) = mpsc::unbounded::<cli::CliRequest>();
    let request = OpenRequest {
        kind: Some(OpenRequestKind::CliConnection((
            cli_receiver,
            Box::new(IgnoredCliResponses),
        ))),
        ..OpenRequest::default()
    };
    let (end_the_wait, wait_ended) = futures::channel::oneshot::channel::<()>();
    let mut ready = cx.update(|cx| {
        crate::open_startup_request(
            request,
            app_state.clone(),
            async move {
                wait_ended.await.ok();
            },
            cx,
        )
    });
    cx.run_until_parked();
    assert!((&mut ready).now_or_never().is_none());

    end_the_wait.send(()).unwrap();
    ready.await;
    drop(cli_requests);
}

#[gpui::test]
async fn test_startup_cli_request_that_comes_too_late_opens_without_the_session(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (cli_requests, cli_receiver) = mpsc::unbounded::<cli::CliRequest>();
    let request = OpenRequest {
        kind: Some(OpenRequestKind::CliConnection((
            cli_receiver,
            Box::new(IgnoredCliResponses),
        ))),
        ..OpenRequest::default()
    };
    cx.update(|cx| {
        crate::open_startup_request(request, app_state.clone(), futures::future::ready(()), cx)
    })
    .await;
    cx.run_until_parked();
    assert_eq!(startup_windows(cx), Vec::new());

    cli_requests
        .unbounded_send(cli_open_request(
            &[path!("/outside.txt")],
            &[],
            cli::OpenBehavior::Default,
            None,
        ))
        .unwrap();
    cx.run_until_parked();
    assert_eq!(
        startup_windows(cx),
        vec![(
            vec![PathBuf::from(path!("/outside.txt"))],
            vec![("outside".to_owned(), false)]
        )]
    );
}

#[gpui::test]
async fn test_startup_file_request_outside_restored_projects_opens_in_the_front_window(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let front_window_roots = crate::restorable_workspaces(&mut cx.to_async(), &app_state)
        .await
        .unwrap()
        .last()
        .unwrap()
        .active_workspace
        .paths
        .paths()
        .to_vec();
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    let window_with_the_file = startup_windows(cx)
        .into_iter()
        .find(|(_, items)| items.contains(&("outside".to_owned(), false)))
        .unwrap();
    assert_eq!(window_with_the_file.0, front_window_roots);
    assert_eq!(startup_windows(cx).len(), 2);
}

#[gpui::test]
async fn test_startup_folder_request_opens_after_the_session_is_restored(cx: &mut TestAppContext) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let new_window = (vec![PathBuf::from(path!("/new"))], Vec::new());
    let (request, _cli) = cli_request(&[path!("/new")], cli::OpenBehavior::Default);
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
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/project"))]
    );
    cx.run_until_parked();
    assert_eq!(
        startup_windows(cx),
        vec![new_window, project_window_with(&[("project file", false)])]
    );
    assert_eq!(active_window_roots(cx), vec![PathBuf::from(path!("/new"))]);
}

#[gpui::test]
async fn test_startup_file_request_restores_the_window_it_opens_in_last(cx: &mut TestAppContext) {
    for file in [path!("/other/note.txt"), path!("/project/file.txt")] {
        let app_state = save_project_and_other_session(cx).await;
        let restored_roots = Rc::new(RefCell::new(Vec::new()));
        let _subscription = cx.update(|cx| {
            let restored_roots = restored_roots.clone();
            cx.observe_new::<MultiWorkspace>(move |multi_workspace, _, cx| {
                let roots = multi_workspace.workspace().read(cx).root_paths(cx);
                restored_roots.borrow_mut().push(roots);
            })
        });
        let (request, _cli) = cli_request(&[file], cli::OpenBehavior::Default);
        open_on_startup(request, &app_state, cx).await;

        let restored_roots = restored_roots.borrow();
        assert_eq!(restored_roots.len(), 2);
        assert!(Path::new(file).starts_with(&restored_roots[1][0]));
        for window in cx.windows() {
            cx.update_window(window, |_, window, _| window.remove_window())
                .unwrap();
        }
        cx.run_until_parked();
    }
}
