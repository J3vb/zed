use super::*;

#[gpui::test]
async fn personal_network_title_action_opens_the_user_subpage(cx: &mut gpui::TestAppContext) {
    open_user_page(cx, personal_network_ui::SETTINGS_PATH, "Server & Client").await;
}

#[gpui::test]
async fn coordinator_action_opens_the_user_subpage(cx: &mut gpui::TestAppContext) {
    open_user_page(cx, personal_orchestrator_ui::SETTINGS_PATH, "Coordinator").await;
}

async fn open_user_page(cx: &mut gpui::TestAppContext, path: &'static str, title: &'static str) {
    cx.update(|cx| {
        test::register_settings(cx);
        release_channel::init("0.0.0".parse().expect("version"), cx);
        crate::init(cx);
    });

    let app_state = cx.update(|cx| {
        let app_state = AppState::test(cx);
        AppState::set_global(app_state.clone(), cx);
        app_state
    });

    app_state
        .fs
        .as_fake()
        .insert_tree("/project", serde_json::json!({ "main.rs": "fn main() {}" }))
        .await;

    let project = cx.update(|cx| {
        Project::local(
            app_state.client.clone(),
            app_state.managed_resources.clone(),
            app_state.user_store.clone(),
            app_state.languages.clone(),
            app_state.fs.clone(),
            None,
            project::LocalProjectFlags::default(),
            cx,
        )
    });
    project
        .update(cx, |project, cx| {
            project.find_or_create_worktree("/project", true, cx)
        })
        .await
        .expect("Failed to create worktree");

    let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| {
            Workspace::new(
                Default::default(),
                project.clone(),
                app_state.clone(),
                window,
                cx,
            )
        });
        MultiWorkspace::new(workspace, window, cx)
    });

    cx.run_until_parked();

    multi_workspace.update_in(cx, |_, window, cx| {
        window.dispatch_action(
            Box::new(OpenSettingsAt {
                path: path.into(),
                target: Some(OpenSettingsAtTarget::User),
            }),
            cx,
        );
    });
    cx.run_until_parked();
    let settings = cx
        .update(|_, cx| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<SettingsWindow>())
        })
        .expect("settings window should open");
    settings
        .read_with(cx, |settings, _| {
            let subpage = settings.sub_page_stack.last().expect("Settings subpage");
            assert_eq!(subpage.link.json_path, Some(path));
            assert_eq!(subpage.link.title.to_string(), title);
            assert!(matches!(settings.current_file, SettingsUiFile::User));
        })
        .expect("read settings");
}
