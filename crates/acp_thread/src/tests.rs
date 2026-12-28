mod assistant_chunks;
mod compaction_events;
mod compaction_summary;
mod disconnect;
mod elicitation;
mod elicitation_validation;
mod entity_metadata;
mod fake_connection;
mod file_access;
mod follow_up;
mod generic_permissions;
mod generic_tool_permissions;
mod interaction_snapshots;
mod keyed_identity;
mod keyed_messages;
mod keyed_snapshots;
mod local_prompts;
mod message_blocks;
mod message_capacity;
mod message_echo;
mod message_snapshots;
mod message_streaming;
mod native_permissions;
mod permission_cancellation;
mod permission_choices;
mod permission_replacement;
mod permission_settlement;
mod permission_updates;
mod plan_metadata;
mod plan_updates;
#[cfg(unix)]
mod process_control;
mod protocol_metadata;
mod receipt_correlation;
mod receipts;
mod refusals;
mod request_elicitation;
mod requests;
mod rewind;
mod session_elicitation;
mod session_messages;
mod session_notices;
mod session_titles;
mod sleep_confirmations;
mod sleep_failures;
mod sleep_prevention;
mod sleep_settings;
mod streaming_cursor;
mod subagents;
mod terminal_identity;
mod terminal_patches;
mod terminal_references;
mod terminal_rewind;
mod terminal_scrollback;
mod tool_authorization;
mod tool_chunks;
mod tool_completion;
mod tool_diffs;
mod tool_identity;
mod tool_labels;
mod tool_locations;
mod tool_output;
mod tool_patches;
mod tool_protocol;
mod tool_resources;
mod turn_completion;
mod unconfirmed_activity;
mod usage;
mod user_chunks;
use super::*;
use agent_client_protocol::schema::IndexMap as AcpIndexMap;
use anyhow::anyhow;
use fake_connection::{FakeAgentConnection, run_until_first_tool_call};
use futures::stream::StreamExt as _;
use futures::{channel::mpsc, future::LocalBoxFuture, select};
use gpui::UpdateGlobal as _;
use gpui::{App, AsyncApp, TaskExt as _, TestAppContext, VisualTestContext, WeakEntity};
use indoc::indoc;
use message_capacity::{test_message_content, test_message_content_mut};
use project::{AgentId, FakeFs};
use rand::{distr, prelude::*};
use requests::{
    request_test_form_elicitation, request_test_permission, request_test_permission_with_id,
    set_prevent_idle_sleep, start_test_turn, test_generic_permission_request,
    track_permission_events,
};
use serde_json::json;
use settings::SettingsStore;
use std::{
    any::Any,
    cell::RefCell,
    path::Path,
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering::SeqCst},
    time::Duration,
};
use util::{path, path_list::PathList};

fn init_test(cx: &mut TestAppContext) {
    env_logger::try_init().ok();
    cx.update(|cx| {
        let mut settings_store = SettingsStore::test(cx);
        settings_store.register_setting::<feature_flags::FeatureFlagsSettings>();
        cx.set_global(settings_store);
    });
}

fn message_test_image() -> acp_v2::ContentBlock {
    acp_v2::ContentBlock::Image(acp_v2::ImageContent::new(
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==",
        "image/png",
    ))
}

fn only_keyed_message(
    thread: &AcpThread,
) -> (&MessageIdentity, &MessageContent, &Option<acp_v2::Meta>) {
    let [entry] = thread.entries() else {
        panic!("expected one message entry");
    };
    match entry {
        AgentThreadEntry::UserMessage(message) => {
            (&message.identity, &message.content, &message.meta)
        }
        AgentThreadEntry::SessionMessage(message) => {
            (&message.identity, &message.content, &message.meta)
        }
        AgentThreadEntry::AssistantMessage(message) => {
            let [chunk] = message.chunks.as_slice() else {
                panic!("expected one assistant chunk");
            };
            match chunk {
                AssistantMessageChunk::Message {
                    identity,
                    block,
                    meta,
                }
                | AssistantMessageChunk::Thought {
                    identity,
                    block,
                    meta,
                } => (identity, block, meta),
            }
        }
        _ => panic!("expected a message"),
    }
}

/// Session messages take chunks through their own API, which also records participants.
fn append_keyed_chunk(
    thread: &mut AcpThread,
    kind: MessageKind,
    chunk: acp_v2::ContentChunk,
    cx: &mut Context<AcpThread>,
) -> Result<()> {
    if kind == MessageKind::Session {
        thread.append_session_message_chunk(
            acp_v2::SessionMessageChunk::new(chunk.message_id, chunk.content).meta(chunk.meta),
            cx,
        )
    } else {
        thread.append_message_chunk(kind, chunk, cx)
    }
}

async fn new_receipt_test_thread(
    cx: &mut TestAppContext,
) -> (Entity<AcpThread>, Rc<StubAgentConnection>) {
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(StubAgentConnection::new().with_receipt_submissions(true));
    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("receipt session should be created");
    (thread, connection)
}

async fn new_agent_owned_test_thread(
    cx: &mut TestAppContext,
) -> (Entity<AcpThread>, Rc<StubAgentConnection>) {
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(StubAgentConnection::new());
    let thread = cx.update(|cx| {
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        cx.new(|cx| {
            AcpThread::new(
                Some(acp_v2::SessionId::new("parent")),
                None,
                None,
                connection.clone(),
                project,
                action_log,
                acp_v2::SessionId::new("child"),
                watch::Receiver::constant(acp_v2::PromptCapabilities::new()),
                cx,
            )
            .agent_owned()
        })
    });
    cx.update(|cx| connection.track_session(&thread, cx));
    (thread, connection)
}

fn idle_with(stop_reason: acp_v2::StopReason) -> acp_v2::StateUpdate {
    acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new().stop_reason(stop_reason))
}

fn legacy_permission_request(
    thread: &mut AcpThread,
    tool_call_id: &str,
    cx: &mut Context<AcpThread>,
) -> Task<RequestPermissionOutcome> {
    thread
        .request_tool_call_authorization(
            acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id), "Edit").into(),
            PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                "allow",
                "Allow",
                acp_v2::PermissionOptionKind::AllowOnce,
            )]),
            AuthorizationKind::PermissionGrant,
            cx,
        )
        .expect("permission request")
}

async fn new_test_thread(cx: &mut TestAppContext) -> Entity<AcpThread> {
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    cx.update(|cx| connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx))
        .await
        .unwrap()
}

fn only_thread_elicitation(thread: &AcpThread) -> (ElicitationEntryId, &Elicitation) {
    let [entry] = thread.entries() else {
        panic!("expected one elicitation entry, got {:?}", thread.entries());
    };
    let AgentThreadEntry::Elicitation(id) = entry else {
        panic!("expected one elicitation entry, got {:?}", thread.entries());
    };
    let Some((_, elicitation)) = thread.elicitation(id) else {
        panic!("missing elicitation entry");
    };
    (id.clone(), elicitation)
}

fn latest_thread_elicitation(thread: &AcpThread) -> (ElicitationEntryId, &Elicitation) {
    let Some(AgentThreadEntry::Elicitation(id)) = thread.entries().last() else {
        panic!("expected latest entry to be an elicitation");
    };
    let Some((_, elicitation)) = thread.elicitation(id) else {
        panic!("missing elicitation entry");
    };
    (id.clone(), elicitation)
}
