use super::*;

#[test]
fn two_pcs_sync_notes_and_meta_with_initial_fetch_and_status_callbacks() {
    let fixture = TwoPcGitFixture::new();

    let observed_states = Arc::new(Mutex::new(Vec::<SyncState>::new()));
    let states_clone = observed_states.clone();
    let sync_a = start_git_sync(
        fixture.pc_a_brain.clone(),
        fast_sync_config("desktop-a", false),
        Some(Arc::new(move |status: SyncStatus| {
            states_clone.lock().expect("lock states").push(status.state);
        })),
    )
    .expect("start pc_a sync");

    // PC A writes a note and updates `_meta/projects.yaml`
    fixture
        .pc_a_brain
        .write_note(WriteNoteRequest {
            path: "projects/demo/notes/architecture.md".to_string(),
            title: "Demo Architecture".to_string(),
            tags: vec!["sync".to_string()],
            content: "Synced from PC A via local bare git remote: sync_token_alpha_11.\n"
                .to_string(),
            project: Some("demo".to_string()),
            expected_revision: None,
            updated_by: Some("desktop-a".to_string()),
            active_project: Some("demo".to_string()),
        })
        .expect("write note on pc_a");

    fs::write(
        fixture.pc_a_dir.join("_meta").join("projects.yaml"),
        "projects:\n  demo:\n    name: Demo Project\n    remotes:\n      - github.com/fictional/demo\n  extra:\n    name: Extra Project\n    remotes:\n      - github.com/fictional/extra\n",
    )
    .expect("update _meta/projects.yaml");

    let status_a = sync_a.sync_now().expect("sync_now on pc_a");
    assert_eq!(status_a.state, SyncState::UpToDate);
    assert!(status_a.last_synced_at.is_some());

    {
        let states = observed_states.lock().expect("lock states");
        assert!(
            states.contains(&SyncState::Syncing),
            "expected Syncing transition in status callback"
        );
        assert_eq!(states.last(), Some(&SyncState::UpToDate));
    }

    // PC B starts with initial_fetch = true -> fetches automatically on startup and updates FTS5
    let sync_b = start_git_sync(
        fixture.pc_b_brain.clone(),
        fast_sync_config("laptop-b", true),
        None,
    )
    .expect("start pc_b sync");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut synced_on_b = false;
    while Instant::now() < deadline {
        let hits = fixture
            .pc_b_brain
            .search_notes(SearchNotesQuery {
                query: "sync_token_alpha_11".to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search on pc_b");
        if hits.len() == 1 && sync_b.status().state == SyncState::UpToDate {
            synced_on_b = true;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        synced_on_b,
        "PC B did not finish initial fetch and index PC A's note"
    );

    let projects_b = fixture
        .pc_b_brain
        .list_projects()
        .expect("list projects on pc_b");
    assert!(
        projects_b.iter().any(|project| project.slug == "extra"),
        "PC B did not sync _meta/projects.yaml"
    );
    assert_eq!(sync_b.status().state, SyncState::UpToDate);

    sync_a.shutdown();
    sync_b.shutdown();
}

#[test]
fn debounced_commit_push_and_periodic_fetch_sync_automatically() {
    let fixture = TwoPcGitFixture::new();

    let mut config_a = fast_sync_config("desktop-a", false);
    config_a.commit_debounce = Duration::from_millis(80);
    config_a.push_debounce = Duration::from_millis(80);

    let mut config_b = fast_sync_config("laptop-b", false);
    config_b.fetch_interval = Duration::from_millis(200);

    let sync_a = start_git_sync(fixture.pc_a_brain.clone(), config_a, None).expect("start sync_a");
    let sync_b = start_git_sync(fixture.pc_b_brain.clone(), config_b, None).expect("start sync_b");

    // PC A writes a note without calling sync_now(): debounce should commit & push automatically,
    // and PC B's periodic fetch should pick it up automatically.
    fixture
        .pc_a_brain
        .create_note(CreateNoteRequest {
            title: "Automatic Debounced Note".to_string(),
            project: Some("demo".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["auto".to_string()],
            content: "Auto synced payload: debounce_periodic_404.\n".to_string(),
            updated_by: Some("desktop-a".to_string()),
        })
        .expect("create note on pc_a");

    let deadline = Instant::now() + Duration::from_secs(6);
    let mut arrived = false;
    while Instant::now() < deadline {
        let hits = fixture
            .pc_b_brain
            .search_notes(SearchNotesQuery {
                query: "debounce_periodic_404".to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search on pc_b");
        if hits.len() == 1 {
            arrived = true;
            break;
        }
        thread::sleep(Duration::from_millis(60));
    }
    assert!(
        arrived,
        "debounced auto-push + periodic fetch did not sync note to PC B"
    );

    sync_a.shutdown();
    sync_b.shutdown();
}

#[test]
fn offline_work_continues_counts_pending_changes_and_catches_up_when_online() {
    let fixture = TwoPcGitFixture::new();

    let sync_a = start_git_sync(
        fixture.pc_a_brain.clone(),
        fast_sync_config("desktop-a", false),
        None,
    )
    .expect("start sync_a");
    let sync_b = start_git_sync(
        fixture.pc_b_brain.clone(),
        fast_sync_config("laptop-b", false),
        None,
    )
    .expect("start sync_b");

    // Take PC B offline
    fixture.set_offline(&fixture.pc_b_dir);

    // PC B continues working offline across two separate commits
    fixture
        .pc_b_brain
        .create_note(CreateNoteRequest {
            title: "Offline Note One".to_string(),
            project: Some("demo".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["offline".to_string()],
            content: "Written offline on laptop: offline_one_101.\n".to_string(),
            updated_by: Some("laptop-b".to_string()),
        })
        .expect("create offline note 1");
    let status_offline_1 = sync_b.sync_now().expect("sync_now offline 1");
    assert_eq!(
        status_offline_1.state,
        SyncState::Offline { pending_changes: 1 }
    );
    assert_eq!(status_offline_1.pending_changes, 1);

    fixture
        .pc_b_brain
        .create_note(CreateNoteRequest {
            title: "Offline Note Two".to_string(),
            project: Some("demo".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["offline".to_string()],
            content: "Second offline note on laptop: offline_two_202.\n".to_string(),
            updated_by: Some("laptop-b".to_string()),
        })
        .expect("create offline note 2");
    let status_offline_2 = sync_b.sync_now().expect("sync_now offline 2");
    assert_eq!(
        status_offline_2.state,
        SyncState::Offline { pending_changes: 2 }
    );
    assert_eq!(status_offline_2.pending_changes, 2);

    // Meanwhile PC A (online) creates a separate note and pushes
    fixture
        .pc_a_brain
        .create_note(CreateNoteRequest {
            title: "Online Note Desktop".to_string(),
            project: Some("demo".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["online".to_string()],
            content: "Created on desktop while laptop was offline: online_desktop_303.\n"
                .to_string(),
            updated_by: Some("desktop-a".to_string()),
        })
        .expect("create online note on pc_a");
    assert_eq!(
        sync_a.sync_now().expect("sync_now pc_a").state,
        SyncState::UpToDate
    );

    // PC B comes back online and catches up automatically via the background loop
    // (without manually calling sync_now).
    sync_b.shutdown();
    let mut auto_retry_config = fast_sync_config("laptop-b", false);
    auto_retry_config.fetch_interval = Duration::from_millis(200);
    let sync_b_auto = start_git_sync(fixture.pc_b_brain.clone(), auto_retry_config, None)
        .expect("restart sync_b with short fetch interval");
    fixture.set_online(&fixture.pc_b_dir);

    let catchup_deadline = Instant::now() + Duration::from_secs(6);
    let mut auto_caught_up = false;
    while Instant::now() < catchup_deadline {
        let status = sync_b_auto.status();
        let hits = fixture
            .pc_b_brain
            .search_notes(SearchNotesQuery {
                query: "online_desktop_303".to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search desktop note on pc_b");
        if status.state == SyncState::UpToDate && status.pending_changes == 0 && hits.len() == 1 {
            auto_caught_up = true;
            break;
        }
        thread::sleep(Duration::from_millis(60));
    }
    assert!(
        auto_caught_up,
        "PC B did not automatically catch up after coming back online"
    );

    // PC A pulls PC B's offline commits
    let caught_up_a = sync_a.sync_now().expect("sync_now pc_a pull");
    assert_eq!(caught_up_a.state, SyncState::UpToDate);

    // Both PCs now have all 3 notes searchable in FTS5
    for marker in ["offline_one_101", "offline_two_202", "online_desktop_303"] {
        let hits_a = fixture
            .pc_a_brain
            .search_notes(SearchNotesQuery {
                query: marker.to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search pc_a");
        let hits_b = fixture
            .pc_b_brain
            .search_notes(SearchNotesQuery {
                query: marker.to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search pc_b");
        assert_eq!(hits_a.len(), 1, "PC A missing {marker}");
        assert_eq!(hits_b.len(), 1, "PC B missing {marker}");
    }

    sync_a.shutdown();
    sync_b_auto.shutdown();
}

#[test]
fn concurrent_sync_now_calls_are_strictly_serialized() {
    let fixture = TwoPcGitFixture::new();
    let sync_a = Arc::new(
        start_git_sync(
            fixture.pc_a_brain.clone(),
            fast_sync_config("desktop-a", false),
            None,
        )
        .expect("start sync_a"),
    );

    let barrier = Arc::new(Barrier::new(6));
    let mut handles = Vec::new();
    for worker_id in 0..6 {
        let brain = fixture.pc_a_brain.clone();
        let sync = sync_a.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            brain
                .create_note(CreateNoteRequest {
                    title: format!("Concurrent Sync Note {worker_id}"),
                    project: Some("demo".to_string()),
                    folder: Some("notes".to_string()),
                    tags: vec!["parallel".to_string()],
                    content: format!("Parallel sync payload {worker_id}.\n"),
                    updated_by: Some(format!("worker-{worker_id}")),
                })
                .expect("create note");
            let status = sync.sync_now().expect("serialized sync_now must succeed");
            assert_eq!(status.state, SyncState::UpToDate);
        }));
    }

    for handle in handles {
        handle.join().expect("join sync worker");
    }

    // Verify PC B receives all 6 notes cleanly
    let sync_b = start_git_sync(
        fixture.pc_b_brain.clone(),
        fast_sync_config("laptop-b", false),
        None,
    )
    .expect("start sync_b");
    assert_eq!(
        sync_b.sync_now().expect("sync_now pc_b").state,
        SyncState::UpToDate
    );
    let hits = fixture
        .pc_b_brain
        .search_notes(SearchNotesQuery {
            query: "Parallel sync payload".to_string(),
            scope: Some(ProjectScope::Project("demo".to_string())),
            limit: Some(20),
            ..Default::default()
        })
        .expect("search parallel notes on pc_b");
    assert_eq!(hits.len(), 6);

    sync_b.shutdown();
    drop(sync_a);
}
