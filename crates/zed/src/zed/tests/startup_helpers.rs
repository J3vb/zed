use super::*;
use pretty_assertions::assert_eq;

pub(super) fn set_on_new_window(
    on_new_window: Option<settings::OnNewWindow>,
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.workspace.on_new_window = on_new_window;
            });
        });
    });
}

pub(super) async fn open_test_workspace_paths(
    paths: Vec<PathBuf>,
    app_state: Arc<AppState>,
    cx: &mut TestAppContext,
) -> workspace::OpenResult {
    let result = cx
        .update(|cx| {
            open_paths(
                &paths,
                app_state,
                OpenOptions {
                    workspace_matching: workspace::WorkspaceMatching::None,
                    ..OpenOptions::default()
                },
                cx,
            )
        })
        .await
        .expect("open workspace paths");
    cx.run_until_parked();
    result
}

pub(super) fn assert_workspace_item_paths(
    workspace: &Entity<Workspace>,
    expected_paths: &[PathBuf],
    cx: &TestAppContext,
) {
    workspace.read_with(cx, |workspace, cx| {
        assert_eq!(workspace.open_item_abs_paths(cx), expected_paths);
        assert_eq!(workspace.items(cx).count(), expected_paths.len());
        let active_path = workspace
            .active_item(cx)
            .and_then(|item| item.project_path(cx))
            .and_then(|path| workspace.project().read(cx).absolute_path(&path, cx));
        assert_eq!(active_path.as_ref(), expected_paths.last());
    });
}

pub(super) async fn init_startup_test(cx: &mut TestAppContext) -> Arc<AppState> {
    let app_state = init_test(cx);
    cx.update(|cx| db::kvp::KeyValueStore::global(cx))
        .write_kvp(onboarding::FIRST_OPEN.to_owned(), "false".to_owned())
        .await
        .unwrap();
    app_state
}

pub(super) async fn restart_startup_test_session(
    app_state: &Arc<AppState>,
    cx: &mut TestAppContext,
) {
    use session::Session;

    let session_id = cx.read(|cx| app_state.session.read(cx).id().to_owned());
    for window in cx.windows() {
        let window = window.downcast::<MultiWorkspace>().unwrap();
        flush_workspace_serialization(&window, cx).await;
        VisualTestContext::from_window(window.into(), cx).deactivate_window();
        window
            .update(cx, |_, window, _| window.remove_window())
            .unwrap();
    }
    cx.run_until_parked();
    assert_eq!(cx.read(|cx| cx.active_window()), None);
    cx.update(|cx| {
        app_state.session.update(cx, |session, _| {
            session.replace_session_for_test(Session::test_with_old_session(session_id));
        });
    });
}

pub(super) async fn add_unsaved_buffer(
    window: WindowHandle<MultiWorkspace>,
    text: &str,
    cx: &mut TestAppContext,
) {
    let editor = window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                Editor::new_in_workspace(workspace, window, cx)
            })
        })
        .unwrap()
        .await
        .unwrap();
    window
        .update(cx, |_, window, cx| {
            editor.update(cx, |editor, cx| editor.insert(text, window, cx));
        })
        .unwrap();
    cx.run_until_parked();
}

pub(super) async fn save_project_and_other_session(cx: &mut TestAppContext) -> Arc<AppState> {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/"),
            json!({
                "other": { "note.txt": "note" },
                "project": { "file.txt": "project file" },
                "new": { "readme.txt": "readme" },
                "outside.txt": "outside",
            }),
        )
        .await;
    open_test_workspace_paths(vec![PathBuf::from(path!("/other"))], app_state.clone(), cx).await;
    let project_window = open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await
    .window;
    add_unsaved_buffer(project_window, "project draft", cx).await;
    restart_startup_test_session(&app_state, cx).await;
    app_state
}

pub(super) async fn save_session_without_folders(cx: &mut TestAppContext) -> Arc<AppState> {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(path!("/"), json!({ "outside.txt": "outside" }))
        .await;
    cx.update(|cx| {
        workspace::open_new(
            Default::default(),
            app_state.clone(),
            cx,
            |workspace, window, cx| {
                Editor::new_file(workspace, &Default::default(), window, cx);
            },
        )
    })
    .await
    .unwrap();
    let window = cx.windows()[0].downcast::<MultiWorkspace>().unwrap();
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace
                .active_item_as::<Editor>(cx)
                .unwrap()
                .update(cx, |editor, cx| editor.insert("UNSAVED", window, cx));
        })
        .unwrap();
    cx.run_until_parked();
    restart_startup_test_session(&app_state, cx).await;
    app_state
}

pub(super) async fn open_on_startup(
    request: OpenRequest,
    app_state: &Arc<AppState>,
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        crate::open_startup_request(request, app_state.clone(), futures::future::pending(), cx)
    })
    .await;
    cx.run_until_parked();
}

pub(super) fn startup_windows(cx: &TestAppContext) -> Vec<(Vec<PathBuf>, Vec<(String, bool)>)> {
    let mut windows = cx
        .windows()
        .into_iter()
        .map(|window| window_contents(window, cx))
        .collect::<Vec<_>>();
    windows.sort();
    windows
}

pub(super) fn window_contents(
    window: gpui::AnyWindowHandle,
    cx: &TestAppContext,
) -> (Vec<PathBuf>, Vec<(String, bool)>) {
    window
        .downcast::<MultiWorkspace>()
        .unwrap()
        .read_with(cx, |multi_workspace, cx| {
            let workspace = multi_workspace.workspace().read(cx);
            let roots = workspace
                .root_paths(cx)
                .iter()
                .map(|path| path.to_path_buf())
                .collect();
            let mut items = workspace
                .items_of_type::<Editor>(cx)
                .map(|editor| {
                    let editor = editor.read(cx);
                    (editor.text(cx), editor.is_dirty(cx))
                })
                .collect::<Vec<_>>();
            items.sort();
            (roots, items)
        })
        .unwrap()
}

pub(super) fn active_window_roots(cx: &TestAppContext) -> Vec<PathBuf> {
    let active_window = cx.read(|cx| cx.active_window()).unwrap();
    window_contents(active_window, cx).0
}

pub(super) fn cli_environment_of(root: &str, cx: &TestAppContext) -> Option<String> {
    cx.windows()
        .into_iter()
        .filter_map(|window| window.downcast::<MultiWorkspace>())
        .find_map(|window| {
            window
                .read_with(cx, |multi_workspace, cx| {
                    let workspace = multi_workspace.workspace().read(cx);
                    (workspace
                        .root_paths(cx)
                        .first()
                        .map(|path| path.to_path_buf())
                        == Some(PathBuf::from(root)))
                    .then(|| {
                        workspace
                            .project()
                            .read(cx)
                            .environment()
                            .read(cx)
                            .inherited_cli_environment()
                            .and_then(|env| env.get("REVIEW_ENV").cloned())
                    })
                })
                .unwrap()
        })
        .unwrap()
}

pub(super) struct IgnoredCliResponses;

impl cli::CliResponseSink for IgnoredCliResponses {
    fn send(&self, _: cli::CliResponse) -> anyhow::Result<()> {
        Ok(())
    }
}

pub(super) fn cli_request(
    paths: &[&str],
    open_behavior: cli::OpenBehavior,
) -> (OpenRequest, mpsc::UnboundedSender<cli::CliRequest>) {
    cli_connection(cli_open_request(paths, &[], open_behavior, None))
}

pub(super) fn terminal_cli_request(
    paths: &[&str],
    open_behavior: cli::OpenBehavior,
) -> (OpenRequest, mpsc::UnboundedSender<cli::CliRequest>) {
    cli_connection(cli_open_request(
        paths,
        &[],
        open_behavior,
        Some(terminal_environment()),
    ))
}

fn terminal_environment() -> collections::HashMap<String, String> {
    collections::HashMap::from_iter([("REVIEW_ENV".to_owned(), "cli".to_owned())])
}

pub(super) fn cli_open_request(
    paths: &[&str],
    urls: &[String],
    open_behavior: cli::OpenBehavior,
    env: Option<collections::HashMap<String, String>>,
) -> cli::CliRequest {
    cli::CliRequest::Open {
        paths: paths.iter().map(|path| path.to_string()).collect(),
        urls: urls.to_vec(),
        diff_paths: Vec::new(),
        diff_all: false,
        wsl: None,
        wait: false,
        open_behavior,
        env,
        user_data_dir: None,
        dev_container: false,
        cwd: None,
    }
}

pub(super) fn cli_connection(
    request: cli::CliRequest,
) -> (OpenRequest, mpsc::UnboundedSender<cli::CliRequest>) {
    let (cli_requests, cli_receiver) = mpsc::unbounded();
    cli_requests.unbounded_send(request).unwrap();
    let request = OpenRequest {
        kind: Some(OpenRequestKind::CliConnection((
            cli_receiver,
            Box::new(IgnoredCliResponses),
        ))),
        ..OpenRequest::default()
    };
    (request, cli_requests)
}

pub(super) fn project_window_with(items: &[(&str, bool)]) -> (Vec<PathBuf>, Vec<(String, bool)>) {
    let mut items = items
        .iter()
        .map(|(text, dirty)| (text.to_string(), *dirty))
        .collect::<Vec<_>>();
    items.sort();
    (vec![PathBuf::from(path!("/project"))], items)
}

pub(super) fn other_window() -> (Vec<PathBuf>, Vec<(String, bool)>) {
    (vec![PathBuf::from(path!("/other"))], Vec::new())
}
