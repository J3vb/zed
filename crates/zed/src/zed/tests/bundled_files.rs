use super::*;
use pretty_assertions::assert_eq;

#[gpui::test]
fn test_bundled_settings_and_themes(cx: &mut App) {
    cx.text_system()
        .add_fonts(vec![
            Assets
                .load("fonts/lilex/Lilex-Regular.ttf")
                .unwrap()
                .unwrap(),
            Assets
                .load("fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf")
                .unwrap()
                .unwrap(),
        ])
        .unwrap();
    let themes = ThemeRegistry::default();
    settings::init(cx);
    theme_settings::init(theme::LoadThemes::JustBase, cx);

    let mut has_default_theme = false;
    for theme_name in themes.list().into_iter().map(|meta| meta.name) {
        let theme = themes.get(&theme_name).unwrap();
        assert_eq!(theme.name, theme_name);
        if theme.name.as_ref() == "One Dark" {
            has_default_theme = true;
        }
    }
    assert!(has_default_theme);
}

#[gpui::test]
async fn test_bundled_files_editor(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    cx.update(init);

    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let _window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));

    cx.update(|cx| {
        cx.dispatch_action(&OpenDefaultSettings);
    });
    cx.run_until_parked();

    assert_eq!(cx.read(|cx| cx.windows().len()), 1);

    let multi_workspace = cx.windows()[0].downcast::<MultiWorkspace>().unwrap();
    let active_editor = multi_workspace
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace
                .workspace()
                .update(cx, |workspace, cx| workspace.active_item_as::<Editor>(cx))
        })
        .unwrap();
    assert!(
        active_editor.is_some(),
        "Settings action should have opened an editor with the default file contents"
    );

    let active_editor = active_editor.unwrap();
    assert!(
        active_editor.read_with(cx, |editor, cx| editor.read_only(cx)),
        "Default settings should be readonly"
    );
    assert!(
        active_editor.read_with(cx, |editor, cx| editor.buffer().read(cx).read_only()),
        "The underlying buffer should also be readonly for the shipped default settings"
    );
}

#[gpui::test]
async fn test_bundled_files_reuse_existing_editor(cx: &mut TestAppContext) {
    let app_state = init_test(cx);
    cx.update(init);

    let project = Project::test(app_state.fs.clone(), [], cx).await;
    let _window = cx.add_window(|window, cx| MultiWorkspace::test_new(project, window, cx));

    cx.update(|cx| {
        cx.dispatch_action(&OpenDefaultSettings);
    });
    cx.run_until_parked();

    let multi_workspace = cx.windows()[0].downcast::<MultiWorkspace>().unwrap();
    let first_item_id = multi_workspace
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                workspace
                    .active_item(cx)
                    .expect("default settings should be open")
                    .item_id()
            })
        })
        .unwrap();

    cx.update(|cx| {
        cx.dispatch_action(&OpenDefaultSettings);
    });
    cx.run_until_parked();

    let (second_item_id, item_count) = multi_workspace
        .update(cx, |multi_workspace, _, cx| {
            multi_workspace.workspace().update(cx, |workspace, cx| {
                let pane = workspace.active_pane().read(cx);
                (
                    pane.active_item()
                        .expect("default settings should still be open")
                        .item_id(),
                    pane.items_len(),
                )
            })
        })
        .unwrap();

    assert_eq!(first_item_id, second_item_id);
    assert_eq!(item_count, 1);
}

#[gpui::test]
async fn test_bundled_languages(cx: &mut TestAppContext) {
    let fs = fs::FakeFs::new(cx.background_executor.clone());
    env_logger::builder().is_test(true).try_init().ok();
    let settings = cx.update(SettingsStore::test);
    cx.set_global(settings);
    let languages = LanguageRegistry::test(cx.executor());
    let languages = Arc::new(languages);
    let node_runtime = cx.new(|_| managed_resources::ManagedResourceStore::default());
    cx.update(|cx| {
        languages::init(languages.clone(), fs, node_runtime, cx);
    });
    for name in languages.language_names() {
        languages
            .language_for_name(name.as_ref())
            .await
            .with_context(|| format!("language name {name}"))
            .unwrap();
    }
    cx.run_until_parked();
}
