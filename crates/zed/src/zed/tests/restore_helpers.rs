use super::*;
use pretty_assertions::assert_eq;

pub(super) async fn save_session_with_a_project_tab(cx: &mut TestAppContext) -> Arc<AppState> {
    let app_state = init_startup_test(cx).await;
    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/"),
        json!({
            "project": { "file.txt": "project file" },
            "new": { "readme.txt": "readme" },
            "outside.txt": "outside",
        }),
    )
    .await;
    open_test_workspace_paths(
        vec![
            PathBuf::from(path!("/project")),
            PathBuf::from(path!("/project/file.txt")),
        ],
        app_state.clone(),
        cx,
    )
    .await;
    restart_startup_test_session(&app_state, cx).await;
    app_state
}

pub(super) fn run_until_a_window_opens(cx: &mut TestAppContext) {
    let mut steps = 0;
    while cx.windows().is_empty() {
        steps += 1;
        assert!(steps < 100_000, "no window was opened");
        if !cx.executor().tick() {
            cx.executor().advance_clock(Duration::from_millis(1));
        }
    }
}

pub(super) async fn start_with_a_project_window_that_is_still_restoring(
    cx: &mut TestAppContext,
) -> (Arc<AppState>, WindowHandle<MultiWorkspace>) {
    let app_state = save_session_with_a_project_tab(cx).await;
    let project_window = start_until_the_project_window_is_restoring(&app_state, cx).await;
    (app_state, project_window)
}

pub(super) async fn start_until_the_project_window_is_restoring(
    app_state: &Arc<AppState>,
    cx: &mut TestAppContext,
) -> WindowHandle<MultiWorkspace> {
    let project_window = start_until_a_window_is_restoring(app_state, cx).await;
    assert_eq!(
        window_contents(project_window.into(), cx),
        (vec![PathBuf::from(path!("/project"))], Vec::new())
    );
    project_window
}

pub(super) async fn start_until_a_window_is_restoring(
    app_state: &Arc<AppState>,
    cx: &mut TestAppContext,
) -> WindowHandle<MultiWorkspace> {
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
    let window = windows[0].downcast::<MultiWorkspace>().unwrap();
    assert!(
        window
            .read_with(cx, |multi_workspace, cx| {
                multi_workspace.workspace().read(cx).is_restoring()
            })
            .unwrap(),
        "the startup wait must end before the saved tabs are restored"
    );
    window
}

pub(super) fn open_tab_with_text(
    window: WindowHandle<MultiWorkspace>,
    text: &str,
    cx: &mut TestAppContext,
) {
    window
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let project = workspace.project().clone();
                let buffer = project.update(cx, |project, cx| {
                    project.create_local_buffer(text, None, false, cx)
                });
                let editor = cx.new(|cx| Editor::for_buffer(buffer, Some(project), window, cx));
                workspace.add_item_to_active_pane(Box::new(editor), None, true, window, cx);
            })
        })
        .unwrap();
}

pub(super) fn project_windows(cx: &TestAppContext) -> Vec<Vec<(String, bool)>> {
    startup_windows(cx)
        .into_iter()
        .filter(|(roots, _)| roots == &[PathBuf::from(path!("/project"))])
        .map(|(_, items)| items)
        .collect()
}

pub(super) fn project_file_link() -> String {
    format!("file://{}", urlencoding::encode(path!("/project/file.txt")))
}

pub(super) fn project_file_window() -> (Vec<PathBuf>, Vec<(String, bool)>) {
    (
        vec![PathBuf::from(path!("/project/file.txt"))],
        vec![("project file".to_owned(), false)],
    )
}
