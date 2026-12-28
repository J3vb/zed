use super::*;

pub(super) fn initialize(app_state: &Arc<AppState>, is_new_install: bool, cx: &mut App) {
    command_palette::init(cx);
    let copilot_chat_configuration = copilot_chat::CopilotChatConfiguration {
        enterprise_uri: settings::CopilotSettings::get_global(cx)
            .enterprise_uri
            .clone(),
    };
    let credentials_provider = zed_credentials_provider::global(cx);
    copilot_chat::init(
        app_state.client.http_client(),
        credentials_provider,
        copilot_chat_configuration,
        cx,
    );

    copilot_ui::init(app_state, cx);
    language_model::init(cx);
    RefreshLlmTokenListener::register(app_state.client.clone(), app_state.user_store.clone(), cx);
    language_models::init(app_state.user_store.clone(), app_state.client.clone(), cx);
    acp_tools::init(cx);
    zed::telemetry_log::init(cx);
    zed::remote_debug::init(cx);
    edit_prediction_ui::init(cx);
    web_search::init(cx);
    web_search_providers::init(app_state.client.clone(), app_state.user_store.clone(), cx);
    snippet_provider::init(cx);
    edit_prediction_registry::init(app_state.client.clone(), app_state.user_store.clone(), cx);
    project::AgentRegistryStore::init_global(
        cx,
        app_state.fs.clone(),
        app_state.client.http_client(),
    );
    agent_ui::init(
        app_state.fs.clone(),
        app_state.languages.clone(),
        is_new_install,
        false,
        cx,
    );
    zed::watch_user_agents_md(app_state.fs.clone(), cx);

    repl::init(app_state.fs.clone(), cx);
    recent_projects::init(cx);
    dev_container::init(cx);

    load_embedded_fonts(cx);
    #[cfg(target_os = "linux")]
    prewarm_fonts(cx);

    editor::init(cx);
    image_viewer::init(cx);
    repl::notebook::init(cx);
    diagnostics::init(cx);

    audio::init(cx);
    workspace::init(app_state.clone(), cx);
    ui_prompt::init(cx);

    go_to_line::init(cx);
    file_finder::init(cx);
    tab_switcher::init(cx);
    outline::init(cx);
    call_hierarchy::init(cx);
    project_bookmarks::init(cx);
    project_symbols::init(cx);
    project_panel::init(cx);
    outline_panel::init(cx);
    tasks_ui::init(cx);
    snippets_ui::init(cx);
    channel::init(&app_state.client, app_state.user_store.clone(), cx);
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
    vim::init(cx);
    terminal_view::init(cx);
    journal::init(app_state.clone(), cx);
    encoding_selector::init(cx);
    language_selector::init(cx);
    line_ending_selector::init(cx);
    lsp_command_selector::init(cx);
    toolchain_selector::init(cx);
    theme_selector::init(cx);
    settings_profile_selector::init(cx);
    language_tools::init(cx);
    call::init(app_state.client.clone(), app_state.user_store.clone(), cx);
    notifications::init(app_state.client.clone(), app_state.user_store.clone(), cx);
    collab_ui::init(app_state, cx);
    git_ui::init(cx);
    feedback::init(cx);
    markdown_preview::init(cx);
    tabular_data_preview::init(cx);
    svg_preview::init(cx);
    onboarding::init(cx);
    settings_ui::init(cx);
    left_menu::init(cx);
    personal_network_ui::init(cx);
    keymap_editor::init(cx);
    extensions_ui::init(cx);
    edit_prediction::init(cx);
    inspector_ui::init(app_state.clone(), cx);
    json_schema_store::init(cx);
    miniprofiler_ui::init(*STARTUP_TIME.get_or_init(Instant::now), cx);
    which_key::init(cx);
    #[cfg(target_os = "windows")]
    etw_tracing::init(cx);
}
