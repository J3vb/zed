use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_startup_file_request_opens_in_its_restored_project(cx: &mut TestAppContext) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(&[path!("/project/file.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true), ("project file", false)]),
        ]
    );
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/project"))]
    );
    assert_eq!(cli_environment_of(path!("/project"), cx), None);
}

#[gpui::test]
async fn test_startup_request_for_file_links_with_positions_puts_each_cursor_in_its_file(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            path!("/project"),
            json!({ "a.txt": "a1\na2\na3\n", "b.txt": "b1\nb2\nb3\n" }),
        )
        .await;
    open_test_workspace_paths(
        vec![PathBuf::from(path!("/project"))],
        app_state.clone(),
        cx,
    )
    .await;
    restart_startup_test_session(&app_state, cx).await;

    let file_link =
        |path_with_position: &str| format!("file://{}", urlencoding::encode(path_with_position));
    let (request, _cli) = cli_connection(cli_open_request(
        &[],
        &[
            file_link(&format!("{}:3", path!("/project/b.txt"))),
            file_link(&format!("{}:2", path!("/project/a.txt"))),
        ],
        cli::OpenBehavior::Default,
        None,
    ));
    open_on_startup(request, &app_state, cx).await;

    let windows = cx.windows();
    assert_eq!(windows.len(), 1);
    let mut cursor_lines = windows[0]
        .downcast::<MultiWorkspace>()
        .unwrap()
        .update(cx, |multi_workspace, _, cx| {
            let editors = multi_workspace
                .workspace()
                .read(cx)
                .items_of_type::<Editor>(cx)
                .collect::<Vec<_>>();
            editors
                .into_iter()
                .map(|editor| {
                    editor.update(cx, |editor, cx| {
                        let cursor_row = editor
                            .selections
                            .newest_adjusted(&editor.display_snapshot(cx))
                            .head()
                            .row;
                        editor
                            .text(cx)
                            .lines()
                            .nth(cursor_row as usize)
                            .map(str::to_owned)
                    })
                })
                .collect::<Vec<_>>()
        })
        .unwrap();
    cursor_lines.sort();
    assert_eq!(
        cursor_lines,
        vec![Some("a2".to_owned()), Some("b3".to_owned())]
    );
}

#[gpui::test]
async fn test_startup_file_link_from_the_cli_opens_in_its_restored_project(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_connection(cli_open_request(
        &[],
        &[project_file_link()],
        cli::OpenBehavior::Default,
        None,
    ));
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true), ("project file", false)]),
        ]
    );
}

#[gpui::test]
async fn test_startup_file_request_without_the_cli_opens_in_its_restored_project(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let request = OpenRequest {
        open_paths: vec![path!("/project/file.txt").to_owned()],
        ..OpenRequest::default()
    };
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true), ("project file", false)]),
        ]
    );
}

#[gpui::test]
async fn test_startup_file_request_joins_a_restored_window_without_folders(
    cx: &mut TestAppContext,
) {
    let app_state = save_session_without_folders(cx).await;
    let (request, _cli) = cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(
            Vec::new(),
            vec![("UNSAVED".to_owned(), true), ("outside".to_owned(), false)]
        )]
    );
}

#[gpui::test]
async fn test_startup_file_request_without_a_saved_session_opens_only_the_file(
    cx: &mut TestAppContext,
) {
    let app_state = init_startup_test(cx).await;
    app_state
        .fs
        .as_fake()
        .insert_tree(path!("/"), json!({ "outside.txt": "outside" }))
        .await;
    let (request, _cli) =
        terminal_cli_request(&[path!("/outside.txt")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(
            vec![PathBuf::from(path!("/outside.txt"))],
            vec![("outside".to_owned(), false)]
        )]
    );
    assert_eq!(
        cli_environment_of(path!("/outside.txt"), cx),
        Some("cli".to_owned())
    );
}
