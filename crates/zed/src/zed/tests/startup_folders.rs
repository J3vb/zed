use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_startup_folder_request_for_a_restored_folder_opens_it_once_with_its_environment(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = terminal_cli_request(&[path!("/project")], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true)]),
        ]
    );
    assert_eq!(
        cli_environment_of(path!("/project"), cx),
        Some("cli".to_owned())
    );
    assert_eq!(cli_environment_of(path!("/other"), cx), None);
    assert_eq!(
        active_window_roots(cx),
        vec![PathBuf::from(path!("/project"))]
    );
}

#[gpui::test]
async fn test_startup_new_window_request_for_a_restored_folder_and_a_file_in_it_opens_it_once(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(
        &[path!("/project"), path!("/project/file.txt")],
        cli::OpenBehavior::AlwaysNew,
    );
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx)
            .into_iter()
            .map(|(roots, _)| roots)
            .collect::<Vec<_>>(),
        vec![
            vec![PathBuf::from(path!("/other"))],
            vec![PathBuf::from(path!("/project"))],
        ]
    );
}

#[gpui::test]
async fn test_startup_folder_request_for_a_new_folder_opens_its_own_window(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = terminal_cli_request(&[path!("/new")], cli::OpenBehavior::ExistingWindow);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (vec![PathBuf::from(path!("/new"))], Vec::new()),
            other_window(),
            project_window_with(&[("project draft", true)]),
        ]
    );
    assert_eq!(
        cli_environment_of(path!("/new"), cx),
        Some("cli".to_owned())
    );
    assert_eq!(active_window_roots(cx), vec![PathBuf::from(path!("/new"))]);
}

#[gpui::test]
async fn test_startup_folder_request_without_the_cli_opens_its_own_window(cx: &mut TestAppContext) {
    let app_state = save_project_and_other_session(cx).await;
    let request = OpenRequest {
        open_paths: vec![path!("/new").to_owned()],
        ..OpenRequest::default()
    };
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (vec![PathBuf::from(path!("/new"))], Vec::new()),
            other_window(),
            project_window_with(&[("project draft", true)]),
        ]
    );
    assert_eq!(active_window_roots(cx), vec![PathBuf::from(path!("/new"))]);
}

#[gpui::test]
async fn test_startup_new_window_request_restores_a_window_without_folders(
    cx: &mut TestAppContext,
) {
    let app_state = save_session_without_folders(cx).await;
    let (request, _cli) = cli_request(&[], cli::OpenBehavior::AlwaysNew);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (Vec::new(), vec![(String::new(), false)]),
            (Vec::new(), vec![("UNSAVED".to_owned(), true)]),
        ]
    );
}

#[gpui::test]
async fn test_bare_startup_cli_request_restores_the_session_once(cx: &mut TestAppContext) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(&[], cli::OpenBehavior::Default);
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            other_window(),
            project_window_with(&[("project draft", true)]),
        ]
    );
}

#[gpui::test]
async fn test_startup_link_request_opens_only_its_window(cx: &mut TestAppContext) {
    let app_state = save_project_and_other_session(cx).await;
    let request = OpenRequest {
        kind: Some(OpenRequestKind::GitCommit {
            sha: "0123456789abcdef".to_owned(),
        }),
        open_paths: vec![path!("/new").to_owned()],
        ..OpenRequest::default()
    };
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![(vec![PathBuf::from(path!("/new"))], Vec::new())]
    );
}

#[gpui::test]
async fn test_startup_request_for_more_folders_than_a_saved_window_restores_that_window(
    cx: &mut TestAppContext,
) {
    let app_state = save_project_and_other_session(cx).await;
    let (request, _cli) = cli_request(
        &[path!("/new"), path!("/project")],
        cli::OpenBehavior::AlwaysNew,
    );
    open_on_startup(request, &app_state, cx).await;

    assert_eq!(
        startup_windows(cx),
        vec![
            (
                vec![
                    PathBuf::from(path!("/new")),
                    PathBuf::from(path!("/project"))
                ],
                Vec::new()
            ),
            other_window(),
            project_window_with(&[("project draft", true)]),
        ]
    );
}
