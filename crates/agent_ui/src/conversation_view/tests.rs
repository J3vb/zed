mod authentication_connection;
mod authentication_retry;
mod authorization;
mod close_sessions;
mod completion_notifications;
mod composer;
mod edit_message;
mod elicitation_connections;
mod embedded_permissions;
mod external_prompts;
mod generic_permission_cards;
mod generic_permissions;
mod insert_selections;
mod interrupt;
mod message_selection;
mod panel_notifications;
mod patch_search;
mod permission_choices;
mod permission_granularity;
mod permission_notifications;
mod permission_order;
mod permission_patterns;
mod permission_row;
mod permission_setup;
mod plan_panel;
mod queue_failures;
mod queue_focus;
mod queue_recovery;
mod queued_messages;
mod reconnect;
mod recovery;
mod regenerate;
mod regenerate_source;
mod request_elicitations;
mod restored_commands;
mod rewind;
mod scroll_restore;
mod scroll_to_user_message;
mod search_content;
mod search_navigation;
mod search_refresh;
mod search_scroll;
mod session_activity;
mod session_connections;
mod session_links;
mod session_notices;
mod session_permissions;
mod shared_patch_search;
mod sign_in;
mod startup;
mod stub_servers;
mod subagent_cards;
mod subagent_tools;
mod subagent_views;
mod terminal_display;
mod terminal_permissions;
mod thinking;
mod thread_defaults;
mod thread_errors;
mod title;
mod transcript_search;
mod usage;
mod user_message;
mod view_setup;
mod workspace_notifications;
use acp_thread::{ClientUserMessageId, StubAgentConnection};
use action_log::ActionLog;
use agent::{AgentTool, EditFileTool, FetchTool, TerminalTool, ToolPermissionContext};
use agent_client_protocol::v1::schema as acp_v1;
use agent_servers::FakeAcpAgentServer;
use authentication_connection::{AuthErrorSource, AuthGatedAgentConnection};
use editor::MultiBufferOffset;
use editor::actions::Paste;
use elicitation_connections::{
    PreloadedElicitationConnection, ReleaseRequestElicitationServer,
    SessionCreationRequestElicitationServer,
};
use feature_flags::FeatureFlagAppExt as _;
use fs::{FakeFs, Fs};
use generic_permission_cards::CapturedGenericPermissionCards;
use gpui::{ClipboardItem, EventEmitter, TestAppContext, VisualTestContext, point, size};
use parking_lot::Mutex;
use permission_setup::{
    click_generic_permission, create_test_acp_thread, draw_thread_list_at,
    generic_permission_prompt, request_test_generic_permission, request_test_tool_authorization,
    request_test_tool_authorization_with_options, select_embedded_child_permission,
    setup_pending_permission_thread, upsert_permission_test_tool,
};
use project::Project;
use restored_commands::RestoredAvailableCommandsConnection;
use serde_json::json;
use session_connections::{
    CwdCapturingConnection, RefusalAgentConnection, ResumeOnlyAgentConnection,
};
use session_links::create_test_acp_subagent;
use settings::SettingsStore;
use std::any::Any;
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
pub(crate) use stub_servers::*;
use view_setup::{
    add_to_workspace, add_to_workspace_with_size, build_test_thread,
    setup_conversation_view_with_initial_content, setup_conversation_view_with_initial_content_opt,
};
use workspace::{Item, MultiWorkspace};

use crate::agent_panel;
use crate::completion_provider::AgentContextSource;
use crate::test_support::register_test_sidebar;
use crate::thread_metadata_store::ThreadMetadataStore;

use super::*;

async fn setup_native_thread(
    cx: &mut TestAppContext,
) -> (
    Entity<ConversationView>,
    Entity<agent::Thread>,
    Arc<language_model::fake_provider::FakeLanguageModelProvider>,
    &mut VisualTestContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let (server, fake_provider) = cx.update(|cx| {
        let fake_provider = language_model::LanguageModelRegistry::test(cx);
        <dyn fs::Fs>::set_global(fs.clone(), cx);
        let thread_store = cx.new(|cx| ThreadStore::new(cx));
        (NativeAgentServer::new(fs, thread_store), fake_provider)
    });
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    let native_thread = conversation_view
        .read_with(cx, |view, cx| view.as_native_thread(cx))
        .expect("native thread");
    (conversation_view, native_thread, fake_provider, cx)
}

fn thread_model_selection(
    thread: &Entity<agent::Thread>,
    cx: &mut VisualTestContext,
) -> serde_json::Value {
    thread.read_with(cx, |thread, _cx| {
        let model = thread.model().expect("default model");
        json!({ "provider": model.provider_id().0, "model": model.id().0 })
    })
}

async fn write_agent_settings(
    thread: &Entity<agent::Thread>,
    agent_settings: serde_json::Value,
    cx: &mut VisualTestContext,
) -> Arc<dyn Fs> {
    let fs = thread.read_with(cx, |thread, cx| thread.project().read(cx).fs().clone());
    fs.create_dir(paths::settings_file().parent().unwrap())
        .await
        .unwrap();
    fs.write(
        paths::settings_file(),
        json!({ "agent": agent_settings }).to_string().as_bytes(),
    )
    .await
    .unwrap();
    fs
}

async fn saved_agent_settings(fs: &Arc<dyn Fs>) -> serde_json::Value {
    let settings: serde_json::Value =
        serde_json::from_str(&fs.load(paths::settings_file()).await.unwrap()).unwrap();
    settings["agent"].clone()
}

async fn setup_conversation_view(
    agent: impl AgentServer + 'static,
    cx: &mut TestAppContext,
) -> (Entity<ConversationView>, &mut VisualTestContext) {
    setup_conversation_view_with_initial_content_opt(agent, None, cx).await
}

fn png_image() -> acp_v1::ContentBlock {
    acp_v1::ContentBlock::Image(acp_v1::ImageContent::new(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
        "image/png",
    ))
}

async fn setup_full_size_conversation_and_send<'a>(
    connection: StubAgentConnection,
    prompt: &str,
    cx: &'a mut TestAppContext,
) -> (Entity<ConversationView>, &'a mut VisualTestContext) {
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw(prompt, cx))
        .await
        .expect("prompt should succeed");
    cx.run_until_parked();
    (conversation_view, cx)
}

pub(crate) fn init_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let settings_store = SettingsStore::test(cx);
        cx.set_global(settings_store);
        // Use an isolated DB so parallel tests can't overwrite each
        // other's global keys (e.g. the last-created entry kind).
        cx.set_global(db::AppDatabase::test_new());
        ThreadMetadataStore::init_global(cx);
        theme_settings::init(theme::LoadThemes::JustBase, cx);
        editor::init(cx);
        agent_panel::init(cx);
        release_channel::init(semver::Version::new(0, 0, 0), cx);
        cx.set_app_identity("dev.zed.Zed", "Zed");
    });
}

fn active_thread(
    conversation_view: &Entity<ConversationView>,
    cx: &TestAppContext,
) -> Entity<ThreadView> {
    cx.read(|cx| {
        conversation_view
            .read(cx)
            .active_thread()
            .expect("No active thread")
            .clone()
    })
}

fn assert_thread_list_item_count_matches_entries(view: &ThreadView, cx: &App) {
    assert_eq!(
        view.list_state.item_count(),
        view.thread.read(cx).entries().len() + usize::from(view.generating_indicator_in_list)
    );
}

fn message_editor(
    conversation_view: &Entity<ConversationView>,
    cx: &TestAppContext,
) -> Entity<MessageEditor> {
    let thread = active_thread(conversation_view, cx);
    cx.read(|cx| thread.read(cx).message_editor.clone())
}

fn release_dropped_entities(cx: &mut VisualTestContext) {
    cx.update(|_, _| ());
    cx.run_until_parked();
}
