use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_open_remote_from_existing_connection_reuses_window(
    cx: &mut TestAppContext,
    server_cx: &mut TestAppContext,
) {
    let app_state = init_test(cx);
    let executor = cx.executor();

    server_cx.update(|cx| {
        release_channel::init(Version::new(0, 0, 0), cx);
    });

    let (connection_options, server_session, connect_guard) =
        RemoteClient::fake_server(cx, server_cx);
    let remote_fs = FakeFs::new(server_cx.executor());
    remote_fs
        .insert_tree(
            path!("/"),
            json!({
                "project": {},
                "other-project": {},
            }),
        )
        .await;

    server_cx.update(HeadlessProject::init);
    let http_client = Arc::new(BlockedHttpClient);
    let languages = Arc::new(LanguageRegistry::new(server_cx.executor()));
    let extension_host_proxy = Arc::new(ExtensionHostProxy::new());
    let _headless = server_cx.new(|cx| {
        HeadlessProject::new(
            HeadlessAppState {
                session: server_session.clone(),
                fs: remote_fs,
                http_client,
                managed_resources: HeadlessProject::create_managed_resources(server_session, cx),
                languages,
                extension_host_proxy,
                startup_time: std::time::Instant::now(),
            },
            false,
            cx,
        )
    });
    drop(connect_guard);

    let mut async_cx = cx.to_async();
    open_remote_project(
        connection_options,
        vec![PathBuf::from(path!("/project"))],
        app_state,
        OpenOptions::default(),
        &mut async_cx,
    )
    .await
    .expect("opening the initial remote project should succeed");
    executor.run_until_parked();

    assert_eq!(cx.update(|cx| cx.windows().len()), 1);
    let window = cx.update(|cx| cx.windows()[0].downcast::<MultiWorkspace>().unwrap());

    window
        .update(cx, |multi_workspace, _, cx| {
            let workspace = multi_workspace.workspace().clone();
            workspace.update(cx, |workspace, cx| {
                let remote_client = workspace
                    .project()
                    .read(cx)
                    .remote_client()
                    .expect("initial project should have a remote client");
                remote_client.update(cx, |remote_client, cx| {
                    remote_client.force_server_not_running(cx);
                });
            });
        })
        .unwrap();
    executor.run_until_parked();

    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, _cx| {
                workspace.set_prompt_for_open_path(Box::new(|_, _, mode, _, _| {
                    let (sender, receiver) = futures::channel::oneshot::channel();
                    sender
                        .send(Some(OpenPathPromptResult {
                            paths: vec![PathBuf::from(path!("/other-project"))],
                            open_in_new_window: mode == OpenPathPromptMode::NewWindow,
                        }))
                        .expect("path prompt receiver should be open");
                    receiver
                }));
            });
            window.dispatch_action(
                Box::new(zed_actions::OpenRemote {
                    from_existing_connection: true,
                    create_new_window: Some(false),
                }),
                cx,
            );
        })
        .unwrap();
    executor.run_until_parked();

    assert_eq!(
        cx.update(|cx| cx.windows().len()),
        1,
        "create_new_window: false should reuse the current window"
    );
    cx.simulate_prompt_answer("Cancel");
    executor.run_until_parked();
}
