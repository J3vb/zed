use super::*;

#[gpui::test]
async fn test_base_keymap(cx: &mut gpui::TestAppContext) {
    let executor = cx.executor();
    let app_state = init_keymap_test(cx);
    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    // From the Atom keymap
    use workspace::ActivatePreviousPane;
    // From the JetBrains keymap
    use workspace::ActivatePreviousItem;
    // From the VSCode keymap
    use debugger_ui::Start;

    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"base_keymap": "Atom"}"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    app_state
        .fs
        .save(
            "/keymap.json".as_ref(),
            &r#"[{"bindings": {"backspace": "test_only::ActionA"}}]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();
    executor.run_until_parked();
    cx.update(|cx| {
        let (keymap_rx, keymap_watcher) = watch_config_file(
            &executor,
            app_state.fs.clone(),
            PathBuf::from("/keymap.json"),
        );
        watch_settings_files(app_state.fs.clone(), cx);
        handle_keymap_file_changes(keymap_rx, keymap_watcher, cx);
    });
    window
        .update(cx, |_, _, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.register_action(|_, _: &ActionA, _window, _cx| {});
                workspace.register_action(|_, _: &ActionB, _window, _cx| {});
                workspace.register_action(|_, _: &ActivatePreviousPane, _window, _cx| {});
                workspace.register_action(|_, _: &ActivatePreviousItem, _window, _cx| {});
                cx.notify();
            });
        })
        .unwrap();
    executor.run_until_parked();
    // Test loading the keymap base at all
    assert_key_bindings_for(
        window.into(),
        cx,
        vec![("backspace", &ActionA), ("k", &ActivatePreviousPane)],
        line!(),
    );

    // Test modifying the users keymap, while retaining the base keymap
    app_state
        .fs
        .save(
            "/keymap.json".as_ref(),
            &r#"[{"bindings": {"backspace": "test_only::ActionB"}}]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    executor.run_until_parked();

    assert_key_bindings_for(
        window.into(),
        cx,
        vec![("backspace", &ActionB), ("k", &ActivatePreviousPane)],
        line!(),
    );

    // Test modifying the base, while retaining the users keymap
    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"base_keymap": "JetBrains"}"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    executor.run_until_parked();

    assert_key_bindings_for(
        window.into(),
        cx,
        vec![
            ("backspace", &ActionB),
            ("{", &ActivatePreviousItem::default()),
        ],
        line!(),
    );

    // Test the VSCode keymap overlay
    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"base_keymap": "VSCode"}"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    executor.run_until_parked();

    window
        .update(cx, |_, _, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.register_action(|_, _: &Start, _window, _cx| {});
                cx.notify();
            });
        })
        .unwrap();
    executor.run_until_parked();

    assert_key_bindings_for(
        window.into(),
        cx,
        vec![("backspace", &ActionB), ("f5", &Start)],
        line!(),
    );
}

#[gpui::test]
async fn test_disabled_keymap_binding(cx: &mut gpui::TestAppContext) {
    let executor = cx.executor();
    let app_state = init_keymap_test(cx);
    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();

    // From the Atom keymap
    use workspace::ActivatePreviousPane;
    // From the JetBrains keymap
    use diagnostics::Deploy;

    window
        .update(cx, |_, _, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.register_action(|_, _: &ActionA, _window, _cx| {});
                workspace.register_action(|_, _: &ActionB, _window, _cx| {});
                workspace.register_action(|_, _: &Deploy, _window, _cx| {});
                cx.notify();
            });
        })
        .unwrap();
    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"base_keymap": "Atom"}"#.into(),
            Default::default(),
        )
        .await
        .unwrap();
    app_state
        .fs
        .save(
            "/keymap.json".as_ref(),
            &r#"[{"bindings": {"backspace": "test_only::ActionA"}}]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    cx.update(|cx| {
        let (keymap_rx, keymap_watcher) = watch_config_file(
            &executor,
            app_state.fs.clone(),
            PathBuf::from("/keymap.json"),
        );

        watch_settings_files(app_state.fs.clone(), cx);
        handle_keymap_file_changes(keymap_rx, keymap_watcher, cx);
    });

    cx.background_executor.run_until_parked();

    cx.background_executor.run_until_parked();
    // Test loading the keymap base at all
    assert_key_bindings_for(
        window.into(),
        cx,
        vec![("backspace", &ActionA), ("k", &ActivatePreviousPane)],
        line!(),
    );

    // Test disabling the key binding for the base keymap
    app_state
        .fs
        .save(
            "/keymap.json".as_ref(),
            &r#"[{"bindings": {"backspace": null}}]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    cx.background_executor.run_until_parked();

    assert_key_bindings_for(
        window.into(),
        cx,
        vec![("k", &ActivatePreviousPane)],
        line!(),
    );

    // Test modifying the base, while retaining the users keymap
    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"base_keymap": "JetBrains"}"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    cx.background_executor.run_until_parked();

    assert_key_bindings_for(window.into(), cx, vec![("6", &Deploy)], line!());
}

#[gpui::test]
async fn test_generate_keymap_json_schema_for_registered_actions(cx: &mut gpui::TestAppContext) {
    init_keymap_test(cx);
    cx.update(|cx| {
        // Make sure it doesn't panic.
        KeymapFile::generate_json_schema_for_registered_actions(cx);
    });
}
