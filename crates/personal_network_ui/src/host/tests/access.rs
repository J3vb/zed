use super::*;

#[gpui::test]
async fn locking_between_request_and_click_revokes_the_old_session(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    let id = fixture.request(cx);
    fixture.status.set(SessionStatus {
        invalidated: true,
        ..UNLOCKED
    });
    assert!(fixture.approve(id, cx).is_err());
    fixture.status.set(UNLOCKED);
    fixture.until(cx, |_, desktop| desktop.connection.is_none());
    assert!(
        fixture
            .state
            .read_with(cx, |state, _| state.desktop.projects.is_empty())
    );
    fixture.connect(cx);
    fixture.status.set(SessionStatus {
        unlocked: false,
        invalidated: true,
        resumed: false,
    });
    fixture.until(cx, |host, desktop| {
        !host.server.connected(&fixture.identity.device_id()) && !desktop.connected
    });
    fixture.status.set(UNLOCKED);
    fixture.connect(cx);
    fixture.status.set(SessionStatus {
        invalidated: true,
        resumed: true,
        ..UNLOCKED
    });
    fixture.until(cx, |host, _| host.resume_on_unlock && !host.server.online());
}

#[gpui::test]
async fn network_change_before_approval_leaves_all_projects_private(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    let id = fixture.request(cx);
    fixture.network_ok.set(false);
    assert!(fixture.approve(id, cx).is_err());
    fixture.until(cx, |host, desktop| {
        !host.server.online() && desktop.connection.is_none()
    });
    fixture
        .state
        .read_with(cx, |state, _| assert!(state.desktop.projects.is_empty()));
}

#[gpui::test]
async fn unapproved_provider_gets_no_prompt_and_the_draft_survives(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    fixture.model_ok.set(false);
    fixture.send_prompt(cx);
    fixture.until(cx, |_, desktop| {
        desktop
            .last_result()
            .is_some_and(|update| update.progress.phase == Phase::Failed)
    });
    assert!(
        fixture
            .model
            .pending_completions_for(&fixture.model.model("fake"))
            .is_empty()
    );
    fixture.state.read_with(cx, |state, _| {
        assert_eq!(state.desktop.draft().text, "isolated test");
        let journal = state.journal.as_ref().expect("journal");
        let errors = journal
            .page(
                &personal_network::LogFilter {
                    errors_only: true,
                    ..Default::default()
                },
                None,
            )
            .expect("log")
            .entries;
        assert!(
            errors
                .iter()
                .any(|entry| entry.event == Event::Agent
                    && entry.connection == state.desktop.session)
        );
        let export = serde_json::to_string(&errors).expect("preview");
        assert!(!export.contains("isolated test"));
    });
}

#[gpui::test]
async fn closing_a_shared_folder_while_approval_is_open_stops_admission(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    let id = fixture.request(cx);
    fixture.project.update(cx, |project, cx| {
        let tree = project.visible_worktrees(cx).next().expect("project root");
        let id = tree.read(cx).id();
        project.remove_worktree(id, cx);
    });
    cx.run_until_parked();
    assert!(fixture.approve(id, cx).is_err());
    fixture.until(cx, |host, desktop| {
        !host.server.online() && desktop.connection.is_none()
    });
    fixture.state.read_with(cx, |state, _| {
        assert!(state.desktop.projects.is_empty());
        let host = state.hosting.as_ref().expect("host");
        assert!(host.server.pending().next().is_none());
        assert!(!host.resume_on_unlock);
        assert!(host.notice.is_some());
    });
}

#[gpui::test]
async fn completed_job_cleanup_preserves_waiting_tasks_and_replay_protection(
    cx: &mut TestAppContext,
) {
    use personal_network::{Command, Request};
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    let send = |command: Command, cx: &mut TestAppContext| {
        fixture.state.read_with(cx, |state, _| {
            state
                .desktop
                .connection
                .as_ref()
                .expect("connected")
                .send(Request::Submit(command))
                .expect("send test request");
        });
    };
    let request = || Command {
        id: Uuid::new_v4(),
        project: "one".into(),
        action: Action::Terminal {
            command: "echo isolated".into(),
        },
    };
    let waiting = request();
    send(waiting.clone(), cx);
    fixture.until(cx, |host, _| host.jobs.contains_key(&waiting.id));
    let first = request();
    for command in std::iter::once(first.clone()).chain((0..32).map(|_| request())) {
        let id = command.id;
        send(command, cx);
        fixture.until(cx, |host, _| host.jobs.contains_key(&id));
        fixture.state.update(cx, |state, cx| {
            let host = state.hosting.as_mut().expect("host");
            let journal = state.journal.as_ref().expect("journal");
            host.terminal(id, false, journal, cx).expect("decline");
            assert!(host.terminal(id, true, journal, cx).is_err());
        });
    }
    send(first.clone(), cx);
    fixture.until(cx, |host, desktop| {
        assert!(
            host.jobs
                .get(&waiting.id)
                .is_some_and(|job| job.approval.is_some())
        );
        assert!(!host.jobs.contains_key(&first.id));
        assert_eq!(host.jobs.len(), 33);
        desktop
            .results()
            .any(|entry| entry.id == first.id && entry.progress.phase == Phase::Interrupted)
    });
}

#[gpui::test]
async fn revoking_a_live_session_keeps_the_turn_on_the_laptop(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    fixture.send_prompt(cx);
    fixture.until(cx, |host, _| {
        host.jobs.values().any(|job| job.progress.thread.is_some())
    });
    let device = fixture.identity.device_id();
    let previous = fixture.state.update(cx, |state, _| {
        let host = state.hosting.as_mut().expect("laptop");
        let connection = host.server.connection_id(&device).expect("live connection");
        host.server
            .revoke(
                &device,
                connection,
                state.journal.as_ref().expect("journal"),
            )
            .expect("revoke");
        assert!(!host.server.connected(&device));
        connection
    });
    let model = fixture.model.model("fake");
    let request = fixture
        .model
        .pending_completions_for(&model)
        .pop()
        .expect("model request");
    fixture
        .model
        .send_text(&model, &request, "after revocation");
    fixture.model.end_stream(&model, &request);
    fixture.until(cx, |host, desktop| {
        !desktop.connected
            && host
                .jobs
                .values()
                .any(|job| job.progress.phase == Phase::Complete)
    });
    let current = fixture.request(cx);
    assert_ne!(previous, current);
    fixture.state.read_with(cx, |state, _| {
        assert!(!state.desktop.connected);
        assert!(
            state
                .desktop
                .results()
                .all(|result| !result.progress.text.contains("after revocation"))
        );
        assert!(
            state
                .hosting
                .as_ref()
                .expect("host")
                .server
                .pending()
                .any(|pending| pending.known)
        );
    });
    fixture.approve(current, cx).expect("fresh approval");
    fixture.until(cx, |_, desktop| {
        desktop.connected
            && desktop
                .results()
                .any(|result| result.progress.text.contains("after revocation"))
    });
    fixture.state.update(cx, |state, _| {
        let host = state.hosting.as_mut().expect("laptop");
        let journal = state.journal.as_ref().expect("journal");
        assert!(host.server.revoke(&device, previous, journal).is_err());
        assert_eq!(host.server.connection_id(&device), Some(current));
        assert_eq!(host.jobs.len(), 1);
    });
}

#[gpui::test]
async fn a_terminal_waiting_for_local_approval_is_in_the_shutdown_guard(cx: &mut TestAppContext) {
    use workspace::shutdown::Reason;
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    fixture.state.update(cx, |state, _| {
        let desktop = &mut state.desktop;
        desktop.select(Selection {
            project: "one".into(),
            tab: Tab::Terminal,
            item: None,
        });
        desktop
            .submit(
                Action::Terminal {
                    command: "echo isolated".into(),
                },
                Draft::default(),
            )
            .expect("terminal request");
    });
    fixture.until(cx, |host, _| {
        host.jobs.values().any(|job| job.approval.is_some())
    });
    let stop = fixture.state.update(cx, |state, cx| {
        assert!(
            state
                .stop_if_unchanged(Reason::StopServer, &[], cx)
                .expect("changed list")
                .is_none()
        );
        let host = state.hosting.as_ref().expect("server still running");
        let tasks = host.active(Reason::StopServer, cx);
        assert!(
            host.power_status
                .is_some_and(|status| !status.keeping_awake)
        );
        assert_eq!(tasks.len(), 1);
        assert_eq!(tasks.first().expect("terminal").status, "Waiting");
        state
            .hosting
            .take()
            .expect("host")
            .stop(Reason::StopServer, cx)
    });
    let (host, result) = stop.await;
    result.expect("save final status");
    assert!(
        host.jobs
            .values()
            .all(|job| job.progress.phase == Phase::Interrupted)
    );
}

#[gpui::test]
async fn per_session_permissions_are_enforced_by_the_laptop(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    let id = fixture.request(cx);
    fixture.state.update(cx, |state, _| {
        let host = state.hosting.as_mut().expect("server");
        host.server
            .configure(id, "one", Some(Rights::default()))
            .expect("read-only grant");
    });
    fixture.approve(id, cx).expect("approve");
    fixture.until(cx, |_, desktop| desktop.connected);
    fixture.state.update(cx, |state, _| {
        assert_eq!(
            state
                .desktop
                .projects
                .first()
                .expect("shared folder")
                .rights,
            Rights::default()
        );
        state.desktop.select(Selection {
            project: "one".into(),
            ..Selection::default()
        });
    });
    fixture.send_prompt(cx);
    fixture.until(cx, |_, desktop| {
        !desktop.waiting() && desktop.error.is_some()
    });
    fixture.state.read_with(cx, |state, _| {
        assert!(state.hosting.as_ref().expect("host").jobs.is_empty());
        assert_eq!(state.desktop.draft().text, "isolated test");
    });
}

#[gpui::test]
async fn model_failure_pauses_network_access_and_records_the_failure(cx: &mut TestAppContext) {
    let fixture = Fixture::new(cx).await.expect("isolated laptop");
    fixture.connect(cx);
    fixture.model_ok.set(false);
    fixture.state.update(cx, |state, _| {
        state.hosting.as_mut().expect("server").last_check =
            Instant::now() - Duration::from_secs(10);
    });
    fixture.until(cx, |host, desktop| {
        !host.server.online() && !desktop.connected
    });
    fixture.state.read_with(cx, |state, _| {
        let log = state
            .journal
            .as_ref()
            .expect("log")
            .page(
                &personal_network::LogFilter {
                    errors_only: true,
                    ..Default::default()
                },
                None,
            )
            .expect("events")
            .entries;
        assert!(log.iter().any(|entry| entry.event == Event::Model));
    });
}
