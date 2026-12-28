use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_new_empty_workspace(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    cx.update(|cx| {
        open_new(
            Default::default(),
            app_state.clone(),
            cx,
            |workspace, window, cx| Editor::new_file(workspace, &Default::default(), window, cx),
        )
    })
    .await
    .unwrap();
    cx.run_until_parked();

    let multi_workspace = cx
        .update(|cx| cx.windows().first().unwrap().downcast::<MultiWorkspace>())
        .unwrap();

    let editor = multi_workspace
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let editor = workspace
                    .active_item(cx)
                    .unwrap()
                    .downcast::<editor::Editor>()
                    .unwrap();
                editor.update(cx, |editor, cx| {
                    assert!(editor.text(cx).is_empty());
                    assert!(!editor.is_dirty(cx));
                });

                editor
            })
        })
        .unwrap();

    let save_task = multi_workspace
        .update(cx, |multi_workspace, window, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace.save_active_item(SaveIntent::Save, window, cx)
            })
        })
        .unwrap();
    app_state.fs.create_dir(Path::new("/root")).await.unwrap();
    cx.background_executor.run_until_parked();
    cx.simulate_new_path_selection(|_| Some(PathBuf::from("/root/the-new-name")));
    save_task.await.unwrap();
    multi_workspace
        .update(cx, |_, _, cx| {
            editor.update(cx, |editor, cx| {
                assert!(!editor.is_dirty(cx));
                assert_eq!(editor.title(cx), "the-new-name");
            });
        })
        .unwrap();
}

#[gpui::test]
async fn test_new_window_initial_items(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    for on_new_window in [
        settings::OnNewWindow::Launchpad,
        settings::OnNewWindow::Readme,
        settings::OnNewWindow::EmptyTab,
    ] {
        set_on_new_window(Some(on_new_window), cx);
        cx.update(|cx| {
            open_new(
                OpenOptions::default(),
                app_state.clone(),
                cx,
                initialize_new_window,
            )
        })
        .await
        .expect("open blank window");
        cx.run_until_parked();

        let window = cx
            .windows()
            .first()
            .expect("blank window")
            .downcast::<MultiWorkspace>()
            .expect("workspace window");
        window
            .update(cx, |multi_workspace, window, cx| {
                let workspace = multi_workspace.workspace().read(cx);
                let expected_items = usize::from(on_new_window == settings::OnNewWindow::EmptyTab);
                assert_eq!(workspace.items(cx).count(), expected_items);
                assert_eq!(workspace.active_pane().read(cx).items_len(), expected_items);
                if expected_items == 1 {
                    let editor = workspace
                        .active_item_as::<Editor>(cx)
                        .expect("empty editor");
                    assert_eq!(editor.read(cx).text(cx), "");
                }
                window.remove_window();
            })
            .expect("read blank window");
        cx.run_until_parked();
    }
}
