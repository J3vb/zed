use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_open_paths_readme_selection(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/root"),
            json!({
                "default": {"README.md": ""},
                "empty_tab": {"README.md": ""},
                "markdown": {"README": "", "README.txt": "", "readme.md": ""},
                "extensionless": {"Readme": ""},
                "fallback": {
                    "README.md": {"file.md": ""},
                    "Readme.txt": ""
                },
                "invalid": {
                    "README.md": {"file.md": ""},
                    "README": {},
                    "README-extra.md": "",
                    "readme.template.md": "",
                    "rEaDmE.Md": "",
                    "README.adoc": "",
                    "prefix-readme.md": "",
                    "docs": {"README.md": ""}
                },
                "first": {"README.txt": ""},
                "second": {"README.md": ""},
                "parent": {"README.md": "", "src": {"README.md": ""}},
                "local_settings": {
                    "README.md": "",
                    ".zed": {
                        "settings.json": r#"{"on_new_window": "readme"}"#
                    }
                },
                "none": {"code.rs": ""},
                "explicit": {"README.md": "", "code.rs": ""},
                "missing": {"README.md": ""}
            }),
        )
        .await;

    let readme = Some(settings::OnNewWindow::Readme);
    for (on_new_window, paths, expected_path, preview) in [
        (None, vec!["default"], None, false),
        (
            Some(settings::OnNewWindow::EmptyTab),
            vec!["empty_tab"],
            None,
            false,
        ),
        (readme, vec!["markdown"], Some("markdown/readme.md"), true),
        (
            readme,
            vec!["extensionless"],
            Some("extensionless/Readme"),
            true,
        ),
        (readme, vec!["fallback"], Some("fallback/Readme.txt"), true),
        (readme, vec!["invalid"], None, false),
        (
            readme,
            vec!["none", "first", "second"],
            Some("first/README.txt"),
            true,
        ),
        (
            readme,
            vec!["parent", "parent/src"],
            Some("parent/README.md"),
            true,
        ),
        (None, vec!["local_settings"], None, false),
        (
            readme,
            vec!["explicit", "explicit/code.rs"],
            Some("explicit/code.rs"),
            false,
        ),
        (
            readme,
            vec!["missing/new.rs", "missing"],
            Some("missing/new.rs"),
            false,
        ),
    ] {
        set_on_new_window(on_new_window, cx);
        let paths = paths
            .iter()
            .map(|path| Path::new(path!("/root")).join(path))
            .collect::<Vec<_>>();
        let expected_paths = expected_path
            .into_iter()
            .map(|path| Path::new(path!("/root")).join(path))
            .collect::<Vec<_>>();
        let result = open_test_workspace_paths(paths, app_state.clone(), cx).await;
        assert_workspace_item_paths(&result.workspace, &expected_paths, cx);
        result.workspace.read_with(cx, |workspace, cx| {
            let pane = workspace.active_pane().read(cx);
            let expected_preview = if preview {
                Some(pane.active_item().expect("README item").item_id())
            } else {
                None
            };
            assert_eq!(pane.preview_item_id(), expected_preview);
        });
        result
            .window
            .update(cx, |_, window, _| window.remove_window())
            .expect("close workspace");
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn test_open_remote_project_readme(cx: &mut TestAppContext, server_cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    set_on_new_window(Some(settings::OnNewWindow::Readme), cx);
    server_cx.update(|cx| {
        release_channel::init(Version::new(0, 0, 0), cx);
        HeadlessProject::init(cx);
    });
    let remote_fs = FakeFs::new(server_cx.executor());
    for (name, explicit_file, expected_file) in [
        ("directory", None, Some("README.md")),
        ("explicit", Some("code.rs"), Some("code.rs")),
        ("failed", Some(path!("/missing-parent/code.rs")), None),
    ] {
        let root = Path::new(path!("/root")).join(name);
        remote_fs
            .insert_tree(&root, json!({"README.md": "", "code.rs": ""}))
            .await;
        let (connection_options, server_session, connect_guard) =
            RemoteClient::fake_server(cx, server_cx);
        let languages = Arc::new(LanguageRegistry::new(server_cx.executor()));
        let _headless = server_cx.new(|cx| {
            HeadlessProject::new(
                HeadlessAppState {
                    session: server_session.clone(),
                    fs: remote_fs.clone(),
                    http_client: Arc::new(BlockedHttpClient),
                    managed_resources: HeadlessProject::create_managed_resources(
                        server_session,
                        cx,
                    ),
                    languages,
                    extension_host_proxy: Arc::new(ExtensionHostProxy::new()),
                    startup_time: std::time::Instant::now(),
                },
                false,
                cx,
            )
        });
        drop(connect_guard);
        let mut paths = vec![root.clone()];
        if let Some(explicit_file) = explicit_file {
            paths.push(root.join(explicit_file));
        }
        let window = open_remote_project(
            connection_options,
            paths,
            app_state.clone(),
            OpenOptions {
                workspace_matching: workspace::WorkspaceMatching::None,
                ..OpenOptions::default()
            },
            &mut cx.to_async(),
        )
        .await
        .expect("open remote project");
        cx.run_until_parked();
        let workspace = window
            .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
            .expect("remote workspace");
        let expected_paths = expected_file
            .into_iter()
            .map(|path| root.join(path))
            .collect::<Vec<_>>();
        assert_workspace_item_paths(&workspace, &expected_paths, cx);
        window
            .update(cx, |_, window, _| window.remove_window())
            .expect("close remote workspace");
        drop(workspace);
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn test_open_paths_readme_after_restoration(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    for restore_item in [false, true] {
        set_on_new_window(Some(settings::OnNewWindow::Launchpad), cx);
        let root = Path::new(path!("/root")).join(format!("restore-{restore_item}"));
        app_state
            .fs
            .as_fake()
            .insert_tree(&root, json!({"README.md": "", "code.rs": ""}))
            .await;
        let mut paths = vec![root.clone()];
        if restore_item {
            paths.push(root.join("code.rs"));
        }
        let result = open_test_workspace_paths(paths, app_state.clone(), cx).await;
        let database_id = result
            .workspace
            .read_with(cx, |workspace, _| workspace.database_id())
            .expect("persisted workspace id");
        flush_workspace_serialization(&result.window, cx).await;
        result
            .window
            .update(cx, |_, window, _| window.remove_window())
            .expect("close workspace");
        drop(result);
        cx.run_until_parked();

        set_on_new_window(Some(settings::OnNewWindow::Readme), cx);
        let result = open_test_workspace_paths(vec![root.clone()], app_state.clone(), cx).await;
        assert_eq!(
            result
                .workspace
                .read_with(cx, |workspace, _| workspace.database_id()),
            Some(database_id)
        );
        let expected_path = root.join(if restore_item { "code.rs" } else { "README.md" });
        assert_workspace_item_paths(&result.workspace, &[expected_path], cx);
        result
            .window
            .update(cx, |_, window, _| window.remove_window())
            .expect("close workspace");
        cx.run_until_parked();
    }
}

#[gpui::test]
async fn test_add_folder_does_not_open_readme(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    set_on_new_window(Some(settings::OnNewWindow::Readme), cx);
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/root"),
            json!({
                "existing": {"code.rs": ""},
                "added": {"README.md": ""}
            }),
        )
        .await;
    let root = Path::new(path!("/root"));
    let result =
        open_test_workspace_paths(vec![root.join("existing")], app_state.clone(), cx).await;
    assert_workspace_item_paths(&result.workspace, &[], cx);
    result
        .window
        .update(cx, |_, window, cx| {
            result.workspace.update(cx, |workspace, cx| {
                workspace.open_paths(
                    vec![root.join("added")],
                    OpenOptions {
                        visible: Some(workspace::OpenVisible::All),
                        ..OpenOptions::default()
                    },
                    None,
                    window,
                    cx,
                )
            })
        })
        .expect("add folder")
        .await;
    cx.run_until_parked();
    result.workspace.read_with(cx, |workspace, cx| {
        assert_eq!(
            workspace
                .root_paths(cx)
                .iter()
                .map(|path| path.to_path_buf())
                .collect::<Vec<_>>(),
            vec![root.join("existing"), root.join("added")]
        );
    });
    assert_workspace_item_paths(&result.workspace, &[], cx);
}

#[gpui::test]
async fn test_open_paths_readme_case_insensitive_fs(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    set_on_new_window(Some(settings::OnNewWindow::Readme), cx);
    let fs = app_state.fs.as_fake();
    fs.set_case_sensitive(false);
    fs.insert_tree(path!("/root"), json!({"readme.md": ""}))
        .await;
    let result =
        open_test_workspace_paths(vec![PathBuf::from(path!("/root"))], app_state.clone(), cx).await;
    assert_workspace_item_paths(
        &result.workspace,
        &[PathBuf::from(path!("/root/readme.md"))],
        cx,
    );
}
