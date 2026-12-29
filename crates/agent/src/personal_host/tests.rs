use super::*;
use crate::{AgentTool as _, DeletePathTool};
use agent_servers::{AgentServer as _, AgentServerDelegate};
use fs::FakeFs;
use gpui::TestAppContext;
use language_model::{
    LanguageModelCompletionEvent, LanguageModelRegistry, LanguageModelToolUse,
    LanguageModelToolUseInput, fake_provider::FakeLanguageModelProvider,
};
use serde_json::json;
use settings::SettingsStore;
use std::{cell::RefCell, path::Path, rc::Rc, time::Duration};

struct Laptop {
    host: Entity<PersonalHost>,
    project: Entity<Project>,
    thread_id: String,
    provider: Arc<FakeLanguageModelProvider>,
}

impl Laptop {
    async fn test_project(
        cx: &mut TestAppContext,
    ) -> (Entity<Project>, Arc<FakeLanguageModelProvider>) {
        let provider = cx.update(|cx| {
            let settings = SettingsStore::test(cx);
            cx.set_global(settings);
            let mut settings = AgentSettings::get_global(cx).clone();
            settings.tool_permissions.default = settings::ToolPermissionMode::Confirm;
            settings.tool_permissions.tools.clear();
            AgentSettings::override_global(settings, cx);
            ThreadStore::init_global(cx);
            LanguageModelRegistry::test(cx)
        });
        let fs = FakeFs::new(cx.executor());
        fs.insert_tree("/", json!({ "a": { "file.txt": "retained" }, "b": {} }))
            .await;
        let project = Project::test(fs, [Path::new("/a")], cx).await;
        (project, provider)
    }

    async fn new(cx: &mut TestAppContext) -> Self {
        let (project, provider) = Self::test_project(cx).await;
        let host = cx
            .update(|cx| PersonalHost::new(project.clone(), cx))
            .expect("local host");
        let thread_id = host
            .update(cx, |host, cx| host.open(None, cx))
            .await
            .expect("new thread");
        cx.update(|cx| {
            let agent = host.read(cx).agent().clone();
            let session_id = acp::SessionId::new(Arc::<str>::from(thread_id.as_str()));
            let native = NativeAgentConnection(agent)
                .thread(&session_id, cx)
                .expect("native thread");
            native.update(cx, |thread, cx| thread.set_title("Laptop test".into(), cx));
        });
        cx.run_until_parked();
        Self {
            host,
            project,
            thread_id,
            provider,
        }
    }

    fn send(&self, cx: &mut TestAppContext) -> Uuid {
        let command_id = Uuid::new_v4();
        self.host
            .update(cx, |host, cx| {
                host.send(&self.thread_id, command_id, "hello".to_owned(), cx)
            })
            .expect("start prompt");
        command_id
    }

    fn snapshot(&self, cx: &TestAppContext) -> ThreadSnapshot {
        cx.read(|cx| self.host.read(cx).snapshot(&self.thread_id, cx))
            .expect("snapshot")
    }

    async fn panel_connection(
        project: &Entity<Project>,
        cx: &mut TestAppContext,
    ) -> Rc<dyn acp_thread::AgentConnection> {
        cx.update(|cx| {
            let state = project.read(cx);
            let delegate = AgentServerDelegate::new(state.agent_server_store().clone(), None, None);
            NativeAgentServer::new(state.fs().clone(), ThreadStore::global(cx)).connect(
                delegate,
                project.clone(),
                cx,
            )
        })
        .await
        .expect("panel connection")
    }

    async fn reopen_in_panel(&self, cx: &mut TestAppContext) -> Entity<AcpThread> {
        let connection = Self::panel_connection(&self.project, cx).await;
        cx.update(|cx| {
            let session_id = acp::SessionId::new(Arc::<str>::from(self.thread_id.as_str()));
            connection.load_session(
                session_id,
                self.project.clone(),
                self.project.read(cx).default_path_list(cx),
                None,
                cx,
            )
        })
        .await
        .expect("reopen the same session")
    }
}

#[gpui::test(iterations = 3)]
async fn personal_host_survives_sixteen_minutes_without_desktop(cx: &mut TestAppContext) {
    let laptop = Laptop::new(cx).await;
    let model = laptop.provider.model("fake");
    laptop.host.read_with(cx, |host, cx| {
        assert!(host.uses_provider(&laptop.thread_id, &model.provider_id(), cx));
        assert!(!host.uses_provider(
            &laptop.thread_id,
            &language_models::provider::llama_cpp::PROVIDER_ID,
            cx
        ));
    });
    let desktop = laptop
        .host
        .read_with(cx, |host, _| host.thread(&laptop.thread_id))
        .expect("desktop handle");
    let original = desktop.downgrade();
    let outcomes = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&laptop.host, {
            let outcomes = outcomes.clone();
            move |_, event: &CommandFinished, _| {
                outcomes.borrow_mut().push((event.command_id, event.status))
            }
        })
    });
    let command_id = laptop.send(cx);
    cx.run_until_parked();
    let request = laptop
        .provider
        .pending_completions_for(&model)
        .pop()
        .expect("native model request");
    laptop
        .provider
        .send_text(&model, &request, "before disconnect ");
    cx.run_until_parked();
    drop(desktop);
    cx.executor().advance_clock(Duration::from_secs(16 * 60));
    cx.run_until_parked();
    assert!(original.is_upgradable());
    assert_eq!(laptop.snapshot(cx).status, HostStatus::Running);
    assert!(outcomes.borrow().is_empty());
    assert!(!laptop.provider.is_stream_closed(&model, &request));
    let active = laptop.host.read_with(cx, |host, cx| host.active_turns(cx));
    assert_eq!(active.len(), 1);
    assert_eq!(active.first().map(|turn| turn.id), Some(command_id));
    laptop
        .provider
        .send_text(&model, &request, "after disconnect");
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    let panel = laptop.reopen_in_panel(cx).await;
    assert_eq!(original, panel);
    assert!(
        panel
            .read_with(cx, |thread, cx| thread.to_markdown(cx))
            .contains("after disconnect")
    );
    laptop.provider.end_stream(&model, &request);
    cx.run_until_parked();
    let reconnected = laptop
        .host
        .update(cx, |host, cx| host.open(Some(laptop.thread_id.clone()), cx))
        .await
        .expect("resume");
    assert_eq!(reconnected, laptop.thread_id);
    let result = laptop.snapshot(cx);
    assert_eq!(result.status, HostStatus::Completed);
    assert_eq!(result.command_id, Some(command_id));
    assert!(result.text.contains("before disconnect after disconnect"));
    assert_eq!(
        (result.turn, result.answer.as_str()),
        (1, "before disconnect after disconnect")
    );
    assert_eq!(&*outcomes.borrow(), &[(command_id, HostStatus::Completed)]);

    let local = panel.update(cx, |thread, cx| {
        thread.send(vec!["continue locally".into()], cx)
    });
    local.await.expect("local follow-up accepted");
    cx.run_until_parked();
    assert_eq!(laptop.snapshot(cx).command_id, None);
    assert_eq!(laptop.snapshot(cx).status, HostStatus::Running);
    let active = laptop.host.read_with(cx, |host, cx| host.active_turns(cx));
    assert_eq!(active.len(), 1);
    assert_ne!(active.first().map(|turn| turn.id), Some(command_id));
    laptop.provider.send_last_text(&model, "local response");
    laptop.provider.end_last(&model);
    cx.run_until_parked();
    assert!(laptop.snapshot(cx).text.contains("local response"));
    assert_eq!(outcomes.borrow().len(), 1);
}

#[gpui::test]
async fn personal_host_adopts_running_panel_session(cx: &mut TestAppContext) {
    let (project, provider) = Laptop::test_project(cx).await;
    let connection = Laptop::panel_connection(&project, cx).await;
    let panel = cx
        .update(|cx| {
            connection.new_session(project.clone(), project.read(cx).default_path_list(cx), cx)
        })
        .await
        .expect("panel session");
    panel
        .update(cx, |thread, cx| {
            thread.send(vec!["started locally".into()], cx)
        })
        .await
        .expect("local turn");
    cx.run_until_parked();
    let session_id = panel.read_with(cx, |thread, _| thread.session_id().0.to_string());
    let host = cx
        .update(|cx| PersonalHost::new(project, cx))
        .expect("start host after panel");
    let id = host
        .update(cx, |host, cx| host.open(Some(session_id), cx))
        .await
        .expect("adopt active panel session");
    host.read_with(cx, |host, cx| {
        assert_eq!(host.thread(&id), Some(panel.clone()));
        let snapshot = host.snapshot(&id, cx).expect("hosted local turn");
        assert_eq!(snapshot.status, HostStatus::Running);
        assert!(snapshot.command_id.is_none());
    });
    drop(panel);
    cx.run_until_parked();
    let model = provider.model("fake");
    provider.send_last_text(&model, "finished without panel");
    provider.end_last(&model);
    cx.run_until_parked();
    let snapshot = host
        .read_with(cx, |host, cx| host.snapshot(&id, cx))
        .expect("completed local turn");
    assert!(snapshot.text.contains("finished without panel"));
    assert!(!snapshot.status.is_active());
}

#[gpui::test]
async fn personal_host_preserves_pending_local_permission(cx: &mut TestAppContext) {
    let laptop = Laptop::new(cx).await;
    let model = laptop.provider.model("fake");
    laptop.send(cx);
    cx.run_until_parked();
    let request = laptop
        .provider
        .pending_completions_for(&model)
        .pop()
        .expect("model request");
    let input = json!({"path": "a/file.txt"});
    laptop.provider.send_event(
        &model,
        &request,
        LanguageModelCompletionEvent::ToolUse(LanguageModelToolUse {
            id: "delete".into(),
            name: DeletePathTool::NAME.into(),
            raw_input: input.to_string(),
            input: LanguageModelToolUseInput::Json(input),
            is_input_complete: true,
            thought_signature: None,
        }),
    );
    laptop.provider.end_stream(&model, &request);
    cx.run_until_parked();
    let waiting = laptop.snapshot(cx);
    assert_eq!(waiting.status, HostStatus::WaitingForPermission);
    assert_eq!(waiting.permissions.len(), 1);
    assert!(
        laptop
            .host
            .update(cx, |host, cx| host.send(
                &laptop.thread_id,
                Uuid::new_v4(),
                "interrupt".to_owned(),
                cx
            ))
            .is_err()
    );
    cx.executor().advance_clock(Duration::from_secs(16 * 60));
    cx.run_until_parked();
    assert_eq!(waiting.permissions, laptop.snapshot(cx).permissions);
    let panel = laptop.reopen_in_panel(cx).await;
    panel.update(cx, |thread, cx| {
        let request = thread
            .pending_permission_requests()
            .next()
            .expect("pending permission");
        assert_eq!(
            request.id.to_string(),
            waiting.permissions.first().expect("question").id
        );
        let option = request
            .legacy_options()
            .and_then(|options| options.first_option_of_kind(acp::PermissionOptionKind::RejectOnce))
            .expect("deny once");
        thread.authorize_permission_request(
            request.id,
            acp_thread::SelectedPermissionOutcome::new(
                option.option_id.clone(),
                option.kind.clone(),
            ),
            cx,
        );
    });
    cx.run_until_parked();
    assert!(laptop.snapshot(cx).permissions.is_empty());
    let fs = laptop
        .project
        .read_with(cx, |project, _| project.fs().clone());
    assert_eq!(
        fs.load(Path::new("/a/file.txt"))
            .await
            .expect("original file"),
        "retained"
    );
    laptop
        .host
        .update(cx, |host, cx| host.stop(&laptop.thread_id, cx))
        .await
        .expect("stop");
    assert_eq!(laptop.snapshot(cx).status, HostStatus::Cancelled);
}

#[gpui::test]
async fn personal_host_reloads_only_its_own_saved_threads(cx: &mut TestAppContext) {
    let laptop = Laptop::new(cx).await;
    let model = laptop.provider.model("fake");
    laptop.send(cx);
    cx.run_until_parked();
    laptop.provider.send_last_text(&model, "saved response");
    laptop.provider.end_last(&model);
    cx.run_until_parked();
    let original = laptop.host.downgrade();
    drop(laptop.host);
    crate::tests::release_dropped_entities(cx);
    assert!(!original.is_upgradable());

    let fs = laptop
        .project
        .read_with(cx, |project, _| project.fs().clone());
    let other_project = Project::test(fs, [Path::new("/b")], cx).await;
    let other_host = cx
        .update(|cx| PersonalHost::new(other_project, cx))
        .expect("other host");
    let entries = other_host
        .update(cx, |host, cx| host.list_threads(cx))
        .await
        .expect("other list");
    assert!(entries.is_empty());
    assert!(
        other_host
            .update(cx, |host, cx| host.open(Some(laptop.thread_id.clone()), cx))
            .await
            .is_err()
    );

    let host = cx
        .update(|cx| PersonalHost::new(laptop.project.clone(), cx))
        .expect("restarted host");
    let entries = host
        .update(cx, |host, cx| host.list_threads(cx))
        .await
        .expect("saved threads");
    assert!(entries.iter().any(|(id, _)| id == &laptop.thread_id));
    let id = host
        .update(cx, |host, cx| host.open(Some(laptop.thread_id.clone()), cx))
        .await
        .expect("saved session");
    assert_eq!(id, laptop.thread_id);
    let snapshot = host
        .read_with(cx, |host, cx| host.snapshot(&id, cx))
        .expect("saved snapshot");
    assert!(snapshot.text.contains("saved response"));
    assert!(!snapshot.status.is_active());
    assert!(snapshot.command_id.is_none());
    assert!(laptop.provider.pending_completions().is_empty());

    let _extra_worktree = laptop
        .project
        .update(cx, |project, cx| project.create_worktree("/b", true, cx))
        .await
        .expect("additional worktree");
    assert!(
        host.read_with(cx, |host, cx| host.snapshot(&id, cx))
            .is_err()
    );
    assert!(
        host.update(cx, |host, cx| host.send(
            &id,
            Uuid::new_v4(),
            "more".to_owned(),
            cx
        ))
        .is_err()
    );
    assert!(laptop.provider.pending_completions().is_empty());
}

#[gpui::test]
async fn personal_host_reports_model_failure(cx: &mut TestAppContext) {
    let laptop = Laptop::new(cx).await;
    let model = laptop.provider.model("fake");
    let id = laptop.send(cx);
    cx.run_until_parked();
    laptop
        .provider
        .send_last_error(&model, language_model::unavailable_error(&model));
    laptop.provider.end_last(&model);
    cx.run_until_parked();
    let failed = laptop.snapshot(cx);
    assert_eq!(failed.status, HostStatus::Failed);
    assert_eq!(failed.command_id, Some(id));
    assert!(
        failed
            .error
            .as_deref()
            .is_some_and(|error| !error.is_empty())
    );
}

#[gpui::test]
async fn personal_host_cancels_before_acceptance(cx: &mut TestAppContext) {
    let laptop = Laptop::new(cx).await;
    let command_id = laptop.send(cx);
    let stop = laptop
        .host
        .update(cx, |host, cx| host.stop(&laptop.thread_id, cx));
    stop.await.expect("stop before acceptance");
    let snapshot = laptop.snapshot(cx);
    assert_eq!(snapshot.status, HostStatus::Cancelled);
    assert_eq!(snapshot.command_id, Some(command_id));
    assert!(laptop.provider.pending_completions().is_empty());
    assert!(snapshot.text.is_empty());
}
