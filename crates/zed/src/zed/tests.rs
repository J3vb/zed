mod action_namespaces;
mod bundled_files;
mod edit_state;
mod file_index;
mod keymap;
mod keymap_helpers;
mod late_tabs;
mod menus;
mod modal_bindings;
mod navigation;
mod new_window;
mod open_entry;
mod open_file;
mod open_paths;
mod open_remote;
mod pane_actions;
mod project_groups;
mod project_restore;
mod quit;
mod readme;
mod reload;
mod restore_helpers;
mod restore_timeout;
mod restored_windows;
mod save;
mod settings_changes;
mod startup_cli;
mod startup_files;
mod startup_folders;
mod startup_helpers;
mod workspace_selection;
use super::*;
use assets::Assets;
use collections::HashSet;
use editor::{DisplayPoint, Editor, MultiBufferOffset, SelectionEffects, display_map::DisplayRow};
use extension::ExtensionHostProxy;
use fs::FakeFs;
use gpui::{
    Action, AnyWindowHandle, App, AssetSource, BorrowAppContext, MenuItem, Modifiers,
    TestAppContext, UpdateGlobal, VisualTestContext, WindowHandle, actions, point, px,
};
use http_client::BlockedHttpClient;
use keymap_helpers::{
    assert_key_bindings_for, base_keymap_bindings_for, bound_action, emacs_bindings_for,
    init_keymap_test, set_helix_or_vim,
};
use language::LanguageRegistry;
use languages::{markdown_lang, rust_lang};
use restore_helpers::{
    open_tab_with_text, project_file_link, project_file_window, project_windows,
    run_until_a_window_opens, save_session_with_a_project_tab, start_until_a_window_is_restoring,
    start_until_the_project_window_is_restoring,
    start_with_a_project_window_that_is_still_restoring,
};
use startup_helpers::{
    IgnoredCliResponses, active_window_roots, add_unsaved_buffer, assert_workspace_item_paths,
    cli_connection, cli_environment_of, cli_open_request, cli_request, init_startup_test,
    open_on_startup, open_test_workspace_paths, other_window, project_window_with,
    restart_startup_test_session, save_project_and_other_session, save_session_without_folders,
    set_on_new_window, startup_windows, terminal_cli_request, window_contents,
};

use project::{Project, ProjectPath};
use remote::RemoteClient;
use remote_server::{HeadlessAppState, HeadlessProject};
use semver::Version;
use serde_json::json;
use settings::{SaturatingBool, SettingsStore, SplicingVec, watch_config_file};
use std::{
    cell::RefCell,
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};
use theme::ThemeRegistry;
use util::{
    path,
    rel_path::{RelPath, rel_path},
};
use workspace::MultiWorkspace;
use workspace::{
    NewFile, OpenOptions, OpenPathPromptResult, OpenVisible, SERIALIZATION_THROTTLE_TIME,
    SaveIntent, SplitDirection, WorkspaceHandle,
    item::SaveOptions,
    item::{Item, ItemHandle},
    open_new, open_paths, pane,
};

async fn flush_workspace_serialization(
    window: &WindowHandle<MultiWorkspace>,
    cx: &mut TestAppContext,
) {
    let all_tasks = window
        .update(cx, |multi_workspace, window, cx| {
            let mut tasks = multi_workspace
                .workspaces()
                .map(|workspace| {
                    workspace.update(cx, |workspace, cx| {
                        workspace.flush_serialization(window, cx)
                    })
                })
                .collect::<Vec<_>>();
            tasks.push(multi_workspace.flush_serialization(cx));
            tasks
        })
        .unwrap();

    futures::future::join_all(all_tasks).await;
}

actions!(test_only, [ActionA, ActionB]);

pub(crate) fn init_test(cx: &mut TestAppContext) -> Arc<AppState> {
    cx.update(|cx| cx.set_global(db::AppDatabase::test_new()));
    init_test_with_state(cx, cx.update(AppState::test))
}

fn set_file_scan_depth(cx: &mut TestAppContext, depth: u32) {
    cx.update(|cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store.update_user_settings(cx, |settings| {
                settings.project.worktree.file_scan_depth = Some(depth);
            });
        });
    });
}

fn init_test_with_state(cx: &mut TestAppContext, mut app_state: Arc<AppState>) -> Arc<AppState> {
    cx.update(move |cx| {
        env_logger::builder().is_test(true).try_init().ok();

        let state = Arc::get_mut(&mut app_state).unwrap();
        state.build_window_options = build_window_options;
        app_state.languages.add(markdown_lang());

        gpui_tokio::init(cx);
        AppState::set_global(app_state.clone(), cx);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        audio::init(cx);
        channel::init(&app_state.client, app_state.user_store.clone(), cx);
        call::init(app_state.client.clone(), app_state.user_store.clone(), cx);
        notifications::init(app_state.client.clone(), app_state.user_store.clone(), cx);
        workspace::init(app_state.clone(), cx);
        release_channel::init(Version::new(0, 0, 0), cx);
        command_palette::init(cx);
        editor::init(cx);
        collab_ui::init(&app_state, cx);
        git_ui::init(cx);
        project_panel::init(cx);
        outline_panel::init(cx);
        terminal_view::init(cx);
        let credentials_provider = zed_credentials_provider::global(cx);
        copilot_chat::init(
            app_state.client.http_client(),
            credentials_provider,
            copilot_chat::CopilotChatConfiguration::default(),
            cx,
        );
        image_viewer::init(cx);
        language_model::init(cx);
        client::RefreshLlmTokenListener::register(
            app_state.client.clone(),
            app_state.user_store.clone(),
            cx,
        );
        language_models::init(app_state.user_store.clone(), app_state.client.clone(), cx);
        web_search::init(cx);
        web_search_providers::init(app_state.client.clone(), app_state.user_store.clone(), cx);
        project::AgentRegistryStore::init_global(
            cx,
            app_state.fs.clone(),
            app_state.client.http_client(),
        );
        agent_ui::init(
            app_state.fs.clone(),
            app_state.languages.clone(),
            true,
            false,
            cx,
        );

        repl::init(app_state.fs.clone(), cx);
        repl::notebook::init(cx);
        tasks_ui::init(cx);
        project::debugger::breakpoint_store::BreakpointStore::init(
            &app_state.client.clone().into(),
        );
        project::debugger::dap_store::DapStore::init(&app_state.client.clone().into(), cx);
        debugger_ui::init(cx);
        initialize_workspace(app_state.clone(), cx);
        search::init(cx);
        lsp_locations::init(cx);
        cx.set_global(workspace::PaneSearchBarCallbacks {
            setup_search_bar: |languages, toolbar, window, cx| {
                let search_bar = cx.new(|cx| search::BufferSearchBar::new(languages, window, cx));
                toolbar.update(cx, |toolbar, cx| {
                    toolbar.add_item(search_bar, window, cx);
                });
            },
            wrap_div_with_search_actions: search::buffer_search::register_pane_search_actions,
        });
        app_state
    })
}

mod personal_network;

async fn open_test_project_window_with_tabs(
    app_state: &Arc<AppState>,
    root_path: &Path,
    tab_paths: &[&RelPath],
    cx: &mut TestAppContext,
) -> WindowHandle<MultiWorkspace> {
    let workspace::OpenResult { window, .. } = cx
        .update(|cx| {
            Workspace::new_local(
                vec![root_path.into()],
                app_state.clone(),
                None,
                None,
                None,
                workspace::OpenMode::Activate,
                cx,
            )
        })
        .await
        .expect("failed to open project workspace");

    let workspace = window
        .read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone())
        .expect("workspace window was closed");
    let worktree_id = workspace.read_with(cx, |workspace, cx| {
        workspace
            .project()
            .read(cx)
            .worktrees(cx)
            .next()
            .expect("project should have a worktree")
            .read(cx)
            .id()
    });

    for tab_path in tab_paths {
        window
            .update(cx, |_, window, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.open_path((worktree_id, *tab_path), None, true, window, cx)
                })
            })
            .expect("workspace window was closed")
            .await
            .expect("failed to open project tab");
    }

    window
}

fn has_view_item(cx: &mut App, item_name: &str) -> bool {
    cx.get_menus()
        .expect("reload_keymaps should populate the menu bar")
        .iter()
        .find(|menu| menu.name == "View")
        .expect("expected a View menu")
        .items
        .iter()
        .any(|item| matches!(item, MenuItem::Action { name, .. } if name == item_name))
}
