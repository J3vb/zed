use std::path::Path;

use agent_ui::{AgentPanel, thread_metadata_store::ThreadMetadataStore};
use fs::FakeFs;
use gpui::{Modifiers, TestAppContext, VisualTestContext};
use language_model::{LanguageModelCompletionEvent, LanguageModelRegistry, TokenUsage};
use personal_network::coordinator::{MessageType, PromptKind, Section};
use personal_network_ui::coordinator;
use personal_orchestrator_host::Host;
use project::{
    Project,
    trusted_worktrees::{self, PathTrust, TrustedWorktrees},
};
use serde_json::json;
use workspace::{AppState, MultiWorkspace};

use super::*;

struct ProjectMenu {
    workspace: gpui::WeakEntity<workspace::Workspace>,
    focus: gpui::FocusHandle,
}

impl gpui::Focusable for ProjectMenu {
    fn focus_handle(&self, _: &App) -> gpui::FocusHandle {
        self.focus.clone()
    }
}

impl Render for ProjectMenu {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .track_focus(&self.focus)
            .w(px(250.))
            .child(project_links(&self.workspace.upgrade().expect("Workspace")))
    }
}

fn click(cx: &mut VisualTestContext, selector: &'static str) {
    let point = cx.debug_bounds(selector).expect(selector).center();
    cx.simulate_click(point, Modifiers::default());
    cx.run_until_parked();
}

#[gpui::test]
async fn project_and_task_chats_preserve_drafts_and_show_the_same_live_panel(
    cx: &mut TestAppContext,
) {
    let directory = tempfile::tempdir().expect("Isolated profile");
    agent_ui::test_support::init_test(cx);
    let provider = cx.update(|cx| {
        agent::ThreadStore::init_global(cx);
        ThreadMetadataStore::init_global(cx);
        LanguageModelRegistry::test(cx).forbid_requests();
        second_brain_ui::SecondBrainStore::init_global(directory.path().join("notes"), cx);
        trusted_worktrees::init(Default::default(), cx);
        personal_network_ui::init_test(directory.path().join("laptop"), cx);
        Host::test_model(cx)
    });
    let model = provider.model("fake");
    let fs = FakeFs::new(cx.executor());
    let root = Path::new(if cfg!(windows) {
        "C:/bookshelf"
    } else {
        "/bookshelf"
    });
    fs.insert_tree(root, json!({"readme.txt":"Books", ".env":"test fixture"}))
        .await;
    cx.update(|cx| <dyn fs::Fs>::set_global(fs.clone(), cx));
    let project = Project::test_with_worktree_trust(fs, [root], cx).await;
    cx.run_until_parked();
    cx.update(|cx| {
        let project = project.read(cx);
        let store = project.worktree_store();
        let roots = project
            .visible_worktrees(cx)
            .map(|tree| PathTrust::Worktree(tree.read(cx).id()))
            .collect();
        TrustedWorktrees::try_get_global(cx)
            .expect("Trust store")
            .update(cx, |trust, cx| trust.trust(&store, roots, cx));
    });
    let (multi, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace = multi.read_with(cx, |multi, _| multi.workspace().clone());
    workspace.update(cx, |workspace, cx| {
        workspace.enable_full_area::<AgentPanel>(cx);
        AppState::set_global(workspace.app_state().clone(), cx);
    });
    cx.run_until_parked();
    let entry = cx
        .update(|_, cx| coordinator::projects(cx))
        .pop()
        .expect("Bookshelf project");
    workspace.update_in(cx, |workspace, window, cx| {
        let handle = cx.weak_entity();
        let menu = cx.new(|cx| ProjectMenu {
            workspace: handle,
            focus: cx.focus_handle(),
        });
        assert!(workspace.show_page(menu, window, cx));
    });
    cx.run_until_parked();
    click(cx, "coordinator-project-link");
    let chat = workspace
        .read_with(cx, |workspace, _| workspace.page::<ProjectChat>())
        .expect("Project chat");
    chat.read_with(cx, |page, _| {
        assert_eq!(page.connection_error, None);
        assert!(page.collapsed.contains(&Section::Done));
        assert_eq!(page.board.slots, 2);
    });
    assert!(cx.debug_bounds("coordinator-chat").is_some());
    cx.simulate_input("Review import");
    cx.dispatch_action(menu::Confirm);
    cx.run_until_parked();
    assert_eq!(provider.pending_completions().len(), 1);
    let reply = |response: serde_json::Value| {
        provider.send_last_event(
            &model,
            LanguageModelCompletionEvent::UsageUpdate(TokenUsage {
                input_tokens: 31,
                output_tokens: 17,
                cache_read_input_tokens: 5,
                cache_creation_input_tokens: 3,
            }),
        );
        provider.send_last_text(&model, response.to_string());
        provider.end_last(&model);
    };
    reply(
        json!({"type":"split","tasks":[{"kind":"research","title":"Import","prompt":"Read import"}]}),
    );
    cx.run_until_parked();
    let id = chat.read_with(cx, |page, _| {
        assert_eq!(page.board.occupied, 1);
        let row = page.board.tasks.first().expect("Worker");
        assert_eq!(row.section, Section::Working);
        row.id
    });
    cx.simulate_input("Project draft");
    click(cx, "coordinator-task-row");
    chat.read_with(cx, |page, cx| {
        assert_eq!(page.selected, Some(id));
        assert!(page.composer.read(cx).is_empty(cx));
        assert!(
            page.board
                .lines
                .iter()
                .any(|line| line.text == "Read import")
        );
    });
    assert!(cx.debug_bounds("coordinator-task-details").is_some());
    assert!(cx.debug_bounds("weekly-usage").is_some());
    cx.simulate_input("Task draft");
    workspace.update_in(cx, |workspace, window, cx| {
        ProjectChat::open(workspace, entry.clone(), window, cx)
    });
    cx.run_until_parked();
    chat.read_with(cx, |page, cx| {
        assert_eq!(page.composer.read(cx).text(cx), "Project draft")
    });
    click(cx, "coordinator-task-row");
    chat.read_with(cx, |page, cx| {
        assert_eq!(page.composer.read(cx).text(cx), "Task draft")
    });
    reply(json!({"type":"tool","tool":{"name":"list_files","search":""}}));
    cx.run_until_parked();
    chat.read_with(cx, |page, _| {
        let listing = page.board.lines.last().expect("Project file names");
        assert_eq!(listing.kind, MessageType::Step);
        assert!(listing.text.contains("readme.txt"));
        assert!(!listing.text.contains(".env"));
    });
    reply(json!({"type":"complete","text":"Import verified"}));
    cx.run_until_parked();
    reply(json!({"type":"complete","text":"All done"}));
    cx.run_until_parked();
    chat.read_with(cx, |page, _| {
        assert!(
            page.board
                .lines
                .iter()
                .any(|line| line.kind == MessageType::Result && line.text == "Import verified")
        );
        assert_eq!(page.board.occupied, 0);
    });
    assert!(cx.debug_bounds("coordinator-task-row").is_none());
    click(cx, "Done");
    assert!(cx.debug_bounds("coordinator-task-row").is_some());

    workspace.update_in(cx, |workspace, window, cx| {
        ProjectChat::open(workspace, entry.clone(), window, cx)
    });
    cx.run_until_parked();
    cx.dispatch_action(menu::Confirm);
    cx.run_until_parked();
    let interrupted = provider
        .pending_completions_for(&model)
        .pop()
        .expect("Second request");
    assert_eq!(cx.update(|_, cx| Host::active(cx)).len(), 1);
    cx.update(|_, cx| Host::stop(cx))
        .await
        .expect("Pause laptop");
    cx.run_until_parked();
    assert!(provider.is_stream_closed(&model, &interrupted));
    assert!(cx.update(|_, cx| Host::active(cx)).is_empty());
    assert_eq!(
        cx.update(|_, cx| Host::pending_projects(cx))
            .await
            .expect("Find interrupted work"),
        vec![entry.id.clone()]
    );
    chat.read_with(cx, |page, _| {
        assert!(page.board.lines.is_empty());
        assert!(page.connection_error.is_some());
    });
    cx.update(|_, cx| entry.open(cx)).await.expect("Reattach");
    cx.run_until_parked();
    chat.read_with(cx, |page, _| {
        assert!(page.connection_error.is_none());
        assert_eq!(page.board.prompts.len(), 1);
        assert_eq!(
            page.board
                .prompts
                .first()
                .expect("Interrupted request")
                .kind,
            PromptKind::Unknown
        );
        assert_eq!(page.board.occupied, 0);
    });
    assert_eq!(
        provider
            .pending_completions_for(&model)
            .iter()
            .filter(|request| !provider.is_stream_closed(&model, request))
            .count(),
        0
    );
    click(cx, "weekly-usage");
    assert!(cx.debug_bounds("coordinator-usage").is_some());
    workspace.read_with(cx, |workspace, cx| {
        let usage = workspace.page::<UsagePage>().expect("Usage");
        let counters = usage.read(cx).data.as_ref().expect("Current week's usage");
        assert_eq!(counters.completed, 1);
        assert_eq!(counters.local.calls, 5);
        assert_eq!(counters.local.missing, 1);
        assert_eq!(counters.local.input, 124);
        assert_eq!(counters.local.output, 68);
        assert_eq!(counters.local.cache_read, 20);
        assert_eq!(counters.local.cache_write, 12);
        assert_eq!(counters.by_model.len(), 1);
        assert_eq!(
            counters.by_model.first().expect("Local model").1,
            counters.local
        );
        assert!(workspace.page::<ProjectChat>().is_none());
    });
}
