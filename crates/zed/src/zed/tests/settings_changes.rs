use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
async fn test_opening_project_settings_when_excluded(cx: &mut gpui::TestAppContext) {
    // Use the proper initialization for runtime state
    let app_state = init_keymap_test(cx);

    eprintln!("Running test_opening_project_settings_when_excluded");

    // 1. Set up a project with some project settings
    let settings_init =
        r#"{ "UNIQUEVALUE": true, "git": { "inline_blame": { "enabled": false } } }"#;
    app_state
        .fs
        .as_fake()
        .insert_tree(
            Path::new("/root"),
            json!({
                ".zed": {
                    "settings.json": settings_init
                }
            }),
        )
        .await;

    eprintln!("Created project with .zed/settings.json containing UNIQUEVALUE");

    // 2. Create a project with the file system and load it
    let project = Project::test(app_state.fs.clone(), [Path::new("/root")], cx).await;

    // Save original settings content for comparison
    let original_settings = app_state
        .fs
        .load(Path::new("/root/.zed/settings.json"))
        .await
        .unwrap();

    let original_settings_str = original_settings.clone();

    // Verify settings exist on disk and have expected content
    eprintln!("Original settings content: {}", original_settings_str);
    assert!(
        original_settings_str.contains("UNIQUEVALUE"),
        "Test setup failed - settings file doesn't contain our marker"
    );

    // 3. Add .zed to file scan exclusions in user settings
    cx.update_global::<SettingsStore, _>(|store, cx| {
        store.update_user_settings(cx, |worktree_settings| {
            worktree_settings.project.worktree.file_scan_exclusions =
                Some(SplicingVec::from(vec![".zed".to_string()]));
        });
    });

    eprintln!("Added .zed to file_scan_exclusions in settings");

    // 4. Run tasks to apply settings
    cx.background_executor.run_until_parked();

    // 5. Critical: Verify .zed is actually excluded from worktree
    let worktree = cx.update(|cx| project.read(cx).worktrees(cx).next().unwrap());

    let has_zed_entry =
        cx.update(|cx| worktree.read(cx).entry_for_path(rel_path(".zed")).is_some());

    eprintln!(
        "Is .zed directory visible in worktree after exclusion: {}",
        has_zed_entry
    );

    // This assertion verifies the test is set up correctly to show the bug
    // If .zed is not excluded, the test will fail here
    assert!(
        !has_zed_entry,
        "Test precondition failed: .zed directory should be excluded but was found in worktree"
    );

    // 6. Create workspace and trigger the actual function that causes the bug
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project.clone(), window, cx));
    let workspace = window
        .read_with(cx, |mw, _| mw.workspace().clone())
        .unwrap();
    window
        .update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                // Call the exact function that contains the bug
                eprintln!("About to call open_project_settings_file");
                open_project_settings_file(workspace, &OpenProjectSettingsFile, window, cx);
            });
        })
        .unwrap();

    // 7. Run background tasks until completion
    cx.background_executor.run_until_parked();

    // 8. Verify file contents after calling function
    let new_content = app_state
        .fs
        .load(Path::new("/root/.zed/settings.json"))
        .await
        .unwrap();

    let new_content_str = new_content;
    eprintln!("New settings content: {}", new_content_str);

    // The bug causes the settings to be overwritten with empty settings
    // So if the unique value is no longer present, the bug has been reproduced
    let bug_exists = !new_content_str.contains("UNIQUEVALUE");
    eprintln!("Bug reproduced: {}", bug_exists);

    // This assertion should fail if the bug exists - showing the bug is real
    assert!(
        new_content_str.contains("UNIQUEVALUE"),
        "BUG FOUND: Project settings were overwritten when opening via command - original custom content was lost"
    );
}

#[gpui::test]
async fn test_disable_ai_crash(cx: &mut gpui::TestAppContext) {
    let app_state = init_test(cx);
    cx.update(init);
    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let _window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));

    cx.run_until_parked();

    cx.update(|cx| {
        SettingsStore::update_global(cx, |settings_store, cx| {
            settings_store.update_user_settings(cx, |settings| {
                settings.project.disable_ai = Some(SaturatingBool(true));
            });
        });
    });

    cx.run_until_parked();

    // If this panics, the test has failed
}

#[gpui::test]
async fn test_invalid_global_tasks_file_shows_notification_on_startup(
    cx: &mut gpui::TestAppContext,
) {
    let app_state = init_test(cx);
    let tasks_file_path = paths::tasks_file().as_path();
    app_state
        .fs
        .create_dir(tasks_file_path.parent().unwrap())
        .await
        .unwrap();
    app_state
        .fs
        .save(
            tasks_file_path,
            &r#"[{ "label": "first" }] [{ "label": "trailing garbage" }]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();

    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));
    cx.run_until_parked();

    let workspace = window
        .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
        .unwrap();
    let notification_id = NotificationId::Named("invalid-global-tasks-file".into());
    let shown_notifications = workspace.read_with(cx, |workspace, _| {
        workspace
            .notification_ids()
            .into_iter()
            .filter(|id| *id == notification_id)
            .count()
    });
    assert_eq!(
        shown_notifications, 1,
        "invalid global tasks file at startup should show an app notification"
    );

    app_state
        .fs
        .save(
            tasks_file_path,
            &r#"[{ "label": "first", "command": "echo" }]"#.into(),
            Default::default(),
        )
        .await
        .unwrap();
    cx.run_until_parked();

    let shown_notifications = workspace.read_with(cx, |workspace, _| {
        workspace
            .notification_ids()
            .into_iter()
            .filter(|id| *id == notification_id)
            .count()
    });
    assert_eq!(
        shown_notifications, 0,
        "fixing the global tasks file should dismiss the notification"
    );
}

#[gpui::test]
async fn test_disable_ai_filters_keybindings(cx: &mut gpui::TestAppContext) {
    let _app_state = init_keymap_test(cx);

    cx.update(load_default_keymap);
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        let has_ai_binding = keymap.bindings().any(|binding| is_ai_keybinding(binding));
        assert!(
            has_ai_binding,
            "expected AI-namespaced bindings in the default keymap before disabling AI"
        );
    });

    cx.update(|cx| {
        SettingsStore::update_global(cx, |settings_store, cx| {
            settings_store.update_user_settings(cx, |settings| {
                settings.project.disable_ai = Some(SaturatingBool(true));
            });
        });
    });

    // The default keymap should drop every AI-namespaced binding so that
    // lower-precedence editor defaults can run instead.
    cx.update(|cx| {
        cx.clear_key_bindings();
        load_default_keymap(cx);
    });
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        if let Some(binding) = keymap.bindings().find(|b| is_ai_keybinding(b)) {
            panic!(
                "expected no AI-namespaced bindings after disabling AI, but found `{}`",
                binding.action().name()
            );
        }
    });

    // User-defined bindings to AI actions should also be filtered.
    let user_binding =
        KeyBinding::new("ctrl-enter", zed_actions::agent::AddSelectionToThread, None);
    cx.update(|cx| reload_keymaps(cx, vec![user_binding]));
    cx.update(|cx| {
        let keymap = cx.key_bindings();
        let keymap = keymap.borrow();
        if let Some(binding) = keymap.bindings().find(|b| is_ai_keybinding(b)) {
            panic!(
                "expected user binding `{}` to be filtered when AI is disabled",
                binding.action().name()
            );
        }
    });
}
