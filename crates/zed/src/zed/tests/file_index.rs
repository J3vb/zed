use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_partial_file_index_status_bar_message(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    set_file_scan_depth(cx, 1);

    let fs = app_state.fs.as_fake();
    fs.insert_tree(
        path!("/root"),
        json!({
            "junk": {
                "a": {
                    "b": {
                        "deep.txt": ""
                    }
                }
            },
            "top.txt": ""
        }),
    )
    .await;

    let project = Project::test(app_state.fs.clone(), [path!("/root").as_ref()], cx).await;
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
    let indicator = workspace.update_in(cx, |workspace, window, cx| {
        activity_indicator::ActivityIndicator::new(workspace, window, cx)
    });
    cx.run_until_parked();

    indicator.update(cx, |indicator, cx| {
        assert_eq!(
            indicator.message_to_render(cx),
            Some("Partial file index".to_string())
        );
    });

    set_file_scan_depth(cx, 0);
    cx.run_until_parked();

    indicator.update(cx, |indicator, cx| {
        assert_eq!(indicator.message_to_render(cx), None);
    });

    set_file_scan_depth(cx, 1);
    cx.run_until_parked();

    indicator.update(cx, |indicator, cx| {
        assert_eq!(
            indicator.message_to_render(cx),
            Some("Partial file index".to_string())
        );
    });

    cx.executor()
        .advance_clock(activity_indicator::DEFERRED_SCAN_MESSAGE_TIMEOUT + Duration::from_secs(1));
    cx.run_until_parked();

    indicator.update(cx, |indicator, cx| {
        assert_eq!(indicator.message_to_render(cx), None);
    });

    fs.insert_tree(
        path!("/root/other"),
        json!({
            "x": {
                "y": ""
            }
        }),
    )
    .await;
    cx.run_until_parked();

    indicator.update(cx, |indicator, cx| {
        assert_eq!(indicator.message_to_render(cx), None);
    });
}
