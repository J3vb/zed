use super::*;

#[gpui::test]
fn test_reload_keymaps_rebuilds_menus(cx: &mut TestAppContext) {
    init_keymap_test(cx);

    cx.update(|cx| reload_keymaps(cx, Vec::new()));
    cx.update(|cx| {
        assert!(
            has_view_item(cx, "Agent Panel"),
            "expected Agent Panel in the View menu when AI is enabled"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics to be in View menu"
        );
    });

    cx.update(|cx| {
        SettingsStore::update_global(cx, |settings_store, cx| {
            settings_store.update_user_settings(cx, |settings| {
                settings.project.disable_ai = Some(SaturatingBool(true))
            });
        })
    });
    cx.update(|cx| {
        reload_keymaps(cx, Vec::new());
    });
    cx.update(|cx| {
        assert!(
            !has_view_item(cx, "Agent Panel"),
            "expected Agent Panel to be removed from the View menu after disabling AI"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics to remain in the View menu"
        );
    });

    cx.update(|cx| {
        SettingsStore::update_global(cx, |settings_store, cx| {
            settings_store.update_user_settings(cx, |settings| {
                settings.project.disable_ai = Some(SaturatingBool(false));
            });
        });
    });
    cx.update(|cx| reload_keymaps(cx, Vec::new()));
    cx.update(|cx| {
        assert!(
            has_view_item(cx, "Agent Panel"),
            "expected Agent Panel back in the View menu after re-enabling AI"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics to remain in the View menu"
        );
    });
}

#[gpui::test]
async fn test_disable_ai_menu_update_with_malformed_keymap(cx: &mut TestAppContext) {
    let executor = cx.executor();
    let app_state = init_keymap_test(cx);
    cx.update(|cx| reload_keymaps(cx, Vec::new()));
    cx.update(|cx| {
        assert!(
            has_view_item(cx, "Agent Panel"),
            "expected Agent Panel before disabling AI"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics in the View menu"
        );
    });

    app_state
        .fs
        .save(
            "/keymap.json".as_ref(),
            &r#"!@!@this is not valid json"#.into(),
            Default::default(),
        )
        .await
        .expect("failed to save malformed keymap.json to the fake fs");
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
    executor.run_until_parked();

    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"disable_ai": true}"#.into(),
            Default::default(),
        )
        .await
        .expect("failed to save disable_ai=true to the fake settings file");
    executor.advance_clock(Duration::from_secs(2));
    executor.run_until_parked();

    cx.update(|cx| {
        assert!(
            !has_view_item(cx, "Agent Panel"),
            "expected Agent Panel removed even though the keymap file is malformed"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics to remain in the View menu"
        );
    });

    app_state
        .fs
        .save(
            paths::settings_file(),
            &r#"{"disable_ai": false}"#.into(),
            Default::default(),
        )
        .await
        .expect("failed to save disable_ai=false to the fake settings file");
    executor.run_until_parked();

    cx.update(|cx| {
        assert!(
            has_view_item(cx, "Agent Panel"),
            "expected Agent Panel added back even though the keymap file is malformed"
        );
        assert!(
            has_view_item(cx, "Diagnostics"),
            "expected Diagnostics to remain in the View menu"
        );
    });
}
