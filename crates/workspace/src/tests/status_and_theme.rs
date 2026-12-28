use super::*;

#[gpui::test]
async fn test_status_bar_visibility(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let (workspace, _cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    // Test with status bar shown (default)
    workspace.read_with(cx, |workspace, cx| {
        let visible = workspace.status_bar_visible(cx);
        assert!(visible, "Status bar should be visible by default");
    });

    // Test with status bar hidden
    cx.update_global(|store: &mut SettingsStore, cx| {
        store.update_user_settings(cx, |settings| {
            settings.status_bar.get_or_insert_default().show = Some(false);
        });
    });

    workspace.read_with(cx, |workspace, cx| {
        let visible = workspace.status_bar_visible(cx);
        assert!(!visible, "Status bar should be hidden when show is false");
    });

    // Test with status bar shown explicitly
    cx.update_global(|store: &mut SettingsStore, cx| {
        store.update_user_settings(cx, |settings| {
            settings.status_bar.get_or_insert_default().show = Some(true);
        });
    });

    workspace.read_with(cx, |workspace, cx| {
        let visible = workspace.status_bar_visible(cx);
        assert!(visible, "Status bar should be visible when show is true");
    });
}

#[gpui::test]
async fn test_toggle_theme_mode_persists_and_updates_active_theme(cx: &mut TestAppContext) {
    use settings::{ThemeName, ThemeSelection};
    use theme::SystemAppearance;
    use zed_actions::theme::ToggleMode;

    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let settings_fs: Arc<dyn fs::Fs> = fs.clone();

    fs.insert_tree(path!("/root"), json!({ "file.rs": "fn main() {}\n" }))
        .await;

    // Build a test project and workspace view so the test can invoke
    // the workspace action handler the same way the UI would.
    let project = Project::test(fs.clone(), [path!("/root").as_ref()], cx).await;
    let (workspace, cx) =
        cx.add_window_view(|window, cx| Workspace::test_new(project.clone(), window, cx));

    // Seed the settings file with a plain static light theme so the
    // first toggle always starts from a known persisted state.
    workspace.update_in(cx, |_workspace, _window, cx| {
        *SystemAppearance::global_mut(cx) = SystemAppearance(theme::Appearance::Light);
        settings::update_settings_file(settings_fs.clone(), cx, |settings, _cx| {
            settings.theme.theme = Some(ThemeSelection::Static(ThemeName("One Light".into())));
        });
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();

    // Confirm the initial persisted settings contain the static theme
    // we just wrote before any toggling happens.
    let settings_text = SettingsStore::load_settings(&settings_fs).await.unwrap();
    assert!(settings_text.contains(r#""theme": "One Light""#));

    // Toggle once. This should migrate the persisted theme settings
    // into light/dark slots and enable system mode.
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_theme_mode(&ToggleMode, window, cx);
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();

    // 1. Static -> Dynamic
    // this assertion checks theme changed from static to dynamic.
    let settings_text = SettingsStore::load_settings(&settings_fs).await.unwrap();
    let parsed: serde_json::Value = settings::parse_json_with_comments(&settings_text).unwrap();
    assert_eq!(
        parsed["theme"],
        serde_json::json!({
            "mode": "system",
            "light": "One Light",
            "dark": "One Dark"
        })
    );

    // 2. Toggle again, suppose it will change the mode to light
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.toggle_theme_mode(&ToggleMode, window, cx);
    });
    cx.executor().advance_clock(Duration::from_millis(200));
    cx.run_until_parked();

    let settings_text = SettingsStore::load_settings(&settings_fs).await.unwrap();
    assert!(settings_text.contains(r#""mode": "light""#));
}
