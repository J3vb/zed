use second_brain::{
    CreateNoteRequest, GitSyncConfig, ProjectScope, SearchNotesQuery, SecondBrain,
    SecondBrainConfig, SyncState, SyncStatus, WriteNoteRequest, start_git_sync,
};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tempfile::TempDir;

fn run_git(dir: &Path, args: &[&str]) -> String {
    let mut command = util::command::new_command("git");
    command
        .current_dir(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0");
    let output = smol::block_on(command.output()).unwrap_or_else(|error| {
        panic!("failed to run git {:?} in {}: {error}", args, dir.display())
    });
    assert!(
        output.status.success(),
        "git {:?} failed in {}:\nstdout: {}\nstderr: {}",
        args,
        dir.display(),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}

struct TwoPcGitFixture {
    _root: TempDir,
    remote_dir: PathBuf,
    pc_a_dir: PathBuf,
    pc_b_dir: PathBuf,
    pc_a_brain: Arc<SecondBrain>,
    pc_b_brain: Arc<SecondBrain>,
}

impl TwoPcGitFixture {
    fn new() -> Self {
        let root = TempDir::new().expect("create fixture temp dir");
        let remote_dir = root.path().join("remote.git");
        let pc_a_dir = root.path().join("pc-a");
        let pc_b_dir = root.path().join("pc-b");
        let cache_a = root.path().join("cache-a").join("index.sqlite");
        let cache_b = root.path().join("cache-b").join("index.sqlite");

        fs::create_dir_all(&remote_dir).expect("create remote dir");
        run_git(&remote_dir, &["init", "--bare", "-b", "main"]);

        // Clone PC A, configure local test identity, create initial commit on `main`.
        run_git(
            root.path(),
            &[
                "clone",
                remote_dir.to_string_lossy().as_ref(),
                pc_a_dir.to_string_lossy().as_ref(),
            ],
        );
        configure_test_git_user(&pc_a_dir, "PC Alpha", "alpha@example.test");
        run_git(&pc_a_dir, &["checkout", "-B", "main"]);

        fs::create_dir_all(pc_a_dir.join("notes").join("shared").join("notes"))
            .expect("create notes");
        fs::create_dir_all(pc_a_dir.join("_meta")).expect("create _meta");
        fs::write(
            pc_a_dir.join("_meta").join("projects.yaml"),
            "projects:\n  demo:\n    name: Demo Project\n    remotes:\n      - github.com/fictional/demo\n",
        )
        .expect("write projects.yaml");
        fs::write(
            pc_a_dir
                .join("notes")
                .join("shared")
                .join("notes")
                .join("welcome.md"),
            "---\ntitle: Welcome\ntags:\n  - init\n---\n\nInitial shared welcome note.\n",
        )
        .expect("write welcome note");
        run_git(&pc_a_dir, &["add", "notes", "_meta"]);
        run_git(&pc_a_dir, &["commit", "-m", "initial seed"]);
        run_git(&pc_a_dir, &["push", "-u", "origin", "main"]);

        // Clone PC B from the same bare remote.
        run_git(
            root.path(),
            &[
                "clone",
                remote_dir.to_string_lossy().as_ref(),
                pc_b_dir.to_string_lossy().as_ref(),
            ],
        );
        configure_test_git_user(&pc_b_dir, "PC Beta", "beta@example.test");

        let pc_a_brain = Arc::new(
            SecondBrain::open(SecondBrainConfig::new(pc_a_dir.clone()).with_index_path(cache_a))
                .expect("open pc_a brain"),
        );
        let pc_b_brain = Arc::new(
            SecondBrain::open(SecondBrainConfig::new(pc_b_dir.clone()).with_index_path(cache_b))
                .expect("open pc_b brain"),
        );

        Self {
            _root: root,
            remote_dir,
            pc_a_dir,
            pc_b_dir,
            pc_a_brain,
            pc_b_brain,
        }
    }

    fn set_offline(&self, pc_dir: &Path) {
        let unreachable = self._root.path().join("offline-unreachable-remote.git");
        run_git(
            pc_dir,
            &[
                "remote",
                "set-url",
                "origin",
                unreachable.to_string_lossy().as_ref(),
            ],
        );
    }

    fn set_online(&self, pc_dir: &Path) {
        run_git(
            pc_dir,
            &[
                "remote",
                "set-url",
                "origin",
                self.remote_dir.to_string_lossy().as_ref(),
            ],
        );
    }
}

fn configure_test_git_user(repo_dir: &Path, name: &str, email: &str) {
    run_git(repo_dir, &["config", "user.name", name]);
    run_git(repo_dir, &["config", "user.email", email]);
    run_git(repo_dir, &["config", "commit.gpgsign", "false"]);
}

/// A sync runs a series of git commands, which together take more than six
/// seconds on a busy Windows runner.
const SYNC_TIMEOUT: Duration = Duration::from_secs(30);

fn fast_sync_config(device_name: &str, initial_fetch: bool) -> GitSyncConfig {
    GitSyncConfig {
        remote_name: "origin".to_string(),
        branch_name: Some("main".to_string()),
        fetch_interval: Duration::from_secs(60),
        commit_debounce: Duration::from_millis(80),
        push_debounce: Duration::from_millis(80),
        initial_fetch,
        device_name: device_name.to_string(),
    }
}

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

    let deadline = Instant::now() + SYNC_TIMEOUT;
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

    let deadline = Instant::now() + SYNC_TIMEOUT;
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

    let catchup_deadline = Instant::now() + SYNC_TIMEOUT;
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
fn both_pcs_offline_editing_same_note_preserves_both_versions_with_zero_merge_markers() {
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

    // Seed a shared base note on both PCs
    fixture
        .pc_a_brain
        .write_note(WriteNoteRequest {
            path: "projects/demo/notes/plan.md".to_string(),
            title: "Project Plan".to_string(),
            tags: vec!["plan".to_string()],
            content: "Shared base paragraph before offline divergence.\n".to_string(),
            project: Some("demo".to_string()),
            expected_revision: None,
            updated_by: Some("desktop-a".to_string()),
            active_project: Some("demo".to_string()),
        })
        .expect("write base plan");
    assert_eq!(
        sync_a.sync_now().expect("push base plan").state,
        SyncState::UpToDate
    );
    assert_eq!(
        sync_b.sync_now().expect("pull base plan").state,
        SyncState::UpToDate
    );

    let plan_a = fixture
        .pc_a_brain
        .read_note("projects/demo/notes/plan.md", None)
        .expect("read plan on pc_a");
    let plan_b = fixture
        .pc_b_brain
        .read_note("projects/demo/notes/plan.md", None)
        .expect("read plan on pc_b");
    assert_eq!(plan_a.content, plan_b.content);
    let rev_a = plan_a.revision;
    let rev_b = plan_b.revision;

    // Take BOTH PCs offline simultaneously
    fixture.set_offline(&fixture.pc_a_dir);
    fixture.set_offline(&fixture.pc_b_dir);

    // Both PCs rewrite the exact same paragraph differently while offline
    fixture
        .pc_a_brain
        .write_note(WriteNoteRequest {
            path: "projects/demo/notes/plan.md".to_string(),
            title: "Project Plan".to_string(),
            tags: vec!["plan".to_string(), "desktop".to_string()],
            content: "DESKTOP_CONFLICT_VERSION_ALPHA: chosen by desktop while offline.\n"
                .to_string(),
            project: Some("demo".to_string()),
            expected_revision: Some(rev_a),
            updated_by: Some("desktop-a".to_string()),
            active_project: Some("demo".to_string()),
        })
        .expect("edit plan on pc_a offline");
    assert!(matches!(
        sync_a.sync_now().expect("offline commit pc_a").state,
        SyncState::Offline { pending_changes: 1 }
    ));

    fixture
        .pc_b_brain
        .write_note(WriteNoteRequest {
            path: "projects/demo/notes/plan.md".to_string(),
            title: "Project Plan".to_string(),
            tags: vec!["plan".to_string(), "laptop".to_string()],
            content: "LAPTOP_CONFLICT_VERSION_BETA: chosen by laptop while offline.\n".to_string(),
            project: Some("demo".to_string()),
            expected_revision: Some(rev_b),
            updated_by: Some("laptop-b".to_string()),
            active_project: Some("demo".to_string()),
        })
        .expect("edit plan on pc_b offline");
    assert!(matches!(
        sync_b.sync_now().expect("offline commit pc_b").state,
        SyncState::Offline { pending_changes: 1 }
    ));

    // PC A comes back online first and pushes cleanly
    fixture.set_online(&fixture.pc_a_dir);
    assert_eq!(
        sync_a.sync_now().expect("pc_a online push").state,
        SyncState::UpToDate
    );

    // PC B comes back online and hits a real text conflict -> BOTH versions preserved, ZERO merge markers
    fixture.set_online(&fixture.pc_b_dir);
    let conflict_status_b = sync_b.sync_now().expect("pc_b online conflict sync");
    let conflict_files_b = match &conflict_status_b.state {
        SyncState::Conflict { conflict_files } => conflict_files.clone(),
        other => panic!("expected SyncState::Conflict on PC B, got {other:?}"),
    };
    assert_eq!(conflict_files_b.len(), 1);
    let conflict_note_path = &conflict_files_b[0];
    assert!(conflict_note_path.starts_with("projects/demo/notes/plan.conflict-"));
    assert!(conflict_note_path.contains("laptop-b"));

    let main_note_b = fixture
        .pc_b_brain
        .read_note("projects/demo/notes/plan.md", None)
        .expect("read main plan on pc_b");
    let copy_note_b = fixture
        .pc_b_brain
        .read_note(conflict_note_path, None)
        .expect("read conflict copy on pc_b");

    assert!(
        main_note_b
            .content
            .contains("DESKTOP_CONFLICT_VERSION_ALPHA")
    );
    assert!(copy_note_b.content.contains("LAPTOP_CONFLICT_VERSION_BETA"));
    assert_eq!(
        copy_note_b.conflict_of.as_deref(),
        Some("projects/demo/notes/plan.md")
    );

    // Verify ZERO git merge conflict markers in either file
    for raw_content in [&main_note_b.content, &copy_note_b.content] {
        assert!(!raw_content.contains("<<<<<<<"));
        assert!(!raw_content.contains("======="));
        assert!(!raw_content.contains(">>>>>>>"));
    }

    // Both versions are searchable in FTS5 on PC B
    assert_eq!(
        fixture
            .pc_b_brain
            .search_notes(SearchNotesQuery {
                query: "LAPTOP_CONFLICT_VERSION_BETA".to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("search conflict copy")
            .len(),
        1
    );

    // PC A pulls the merge commit and also gets both versions cleanly
    let conflict_status_a = sync_a.sync_now().expect("pc_a pull conflict commit");
    assert!(matches!(
        conflict_status_a.state,
        SyncState::Conflict { .. }
    ));
    let copy_note_a = fixture
        .pc_a_brain
        .read_note(conflict_note_path, None)
        .expect("PC A should also have the conflict copy");
    assert!(copy_note_a.content.contains("LAPTOP_CONFLICT_VERSION_BETA"));

    // After user resolves the conflict by removing the conflict copy, both PCs return to UpToDate
    fs::remove_file(
        fixture
            .pc_b_brain
            .resolve_absolute_path(conflict_note_path)
            .expect("resolve conflict copy path"),
    )
    .expect("remove resolved conflict copy");
    assert_eq!(
        sync_b
            .sync_now()
            .expect("pc_b sync after resolving conflict")
            .state,
        SyncState::UpToDate
    );
    assert_eq!(
        sync_a
            .sync_now()
            .expect("pc_a sync after resolving conflict")
            .state,
        SyncState::UpToDate
    );

    sync_a.shutdown();
    sync_b.shutdown();
}

#[test]
fn pre_commit_secret_check_blocks_only_suspicious_note_and_syncs_safe_notes() {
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

    // Simulate direct disk writes (e.g., pasted in an editor outside MCP):
    // one safe note + one note containing a fake secret.
    let fake_pat = ["ghp_", "syncfake1234567890abcdefghijklmnop"].concat();
    let safe_file = fixture
        .pc_a_dir
        .join("notes")
        .join("shared")
        .join("notes")
        .join("safe-sync.md");
    let blocked_file = fixture
        .pc_a_dir
        .join("notes")
        .join("shared")
        .join("notes")
        .join("blocked-secret.md");

    fs::write(
        &safe_file,
        "---\ntitle: Safe Note\n---\n\nSafe content that must still sync: safe_sync_ok_77.\n",
    )
    .expect("write safe note");
    fs::write(
        &blocked_file,
        format!("---\ntitle: Oops Secret\n---\n\nAccidentally pasted token: {fake_pat}\n"),
    )
    .expect("write blocked note");

    let status_a = sync_a.sync_now().expect("sync_now with one blocked note");
    let blocked_notes = match &status_a.state {
        SyncState::BlockedSecret { blocked_notes } => blocked_notes.clone(),
        other => panic!("expected SyncState::BlockedSecret, got {other:?}"),
    };
    assert_eq!(blocked_notes.len(), 1);
    assert_eq!(
        blocked_notes[0].path,
        "notes/shared/notes/blocked-secret.md"
    );

    assert!(status_a.is_complete());
    let away = fixture.remote_dir.with_extension("away");
    fs::rename(&fixture.remote_dir, &away).expect("take the remote offline");
    let offline_status = sync_a.sync_now().expect("sync_now without the remote");
    assert!(matches!(
        offline_status.state,
        SyncState::BlockedSecret { .. }
    ));
    assert!(!offline_status.is_complete());
    fs::rename(&away, &fixture.remote_dir).expect("bring the remote back");

    // Verify secret value NEVER leaks into SyncStatus or serialized JSON
    let serialized = serde_json::to_string(&status_a).expect("serialize SyncStatus");
    assert!(!serialized.contains(&fake_pat));
    assert!(!format!("{status_a:?}").contains(&fake_pat));

    // Safe note MUST have been committed, pushed, and received by PC B
    assert_eq!(
        sync_b.sync_now().expect("sync_now pc_b").state,
        SyncState::UpToDate
    );
    let safe_on_b = fixture
        .pc_b_brain
        .read_note("shared/notes/safe-sync.md", None)
        .expect("PC B must receive safe note even when another note was blocked");
    assert!(safe_on_b.content.contains("safe_sync_ok_77"));

    // Blocked note MUST NOT exist on PC B or in Git history
    assert!(
        fixture
            .pc_b_brain
            .read_note("shared/notes/blocked-secret.md", None)
            .is_err()
    );
    let committed_files = run_git(&fixture.pc_a_dir, &["ls-files"]);
    assert!(!committed_files.contains("blocked-secret.md"));

    // Once user removes the secret from the blocked file, next sync commits & pushes it cleanly
    fs::write(
        &blocked_file,
        "---\ntitle: Cleaned Note\n---\n\nSecret removed, now safe to sync: cleaned_note_88.\n",
    )
    .expect("clean blocked note");

    let cleaned_status = sync_a.sync_now().expect("sync_now after cleaning secret");
    assert_eq!(cleaned_status.state, SyncState::UpToDate);
    assert!(cleaned_status.blocked_notes.is_empty());

    assert_eq!(
        sync_b.sync_now().expect("pc_b pull cleaned note").state,
        SyncState::UpToDate
    );
    let cleaned_on_b = fixture
        .pc_b_brain
        .read_note("shared/notes/blocked-secret.md", None)
        .expect("PC B should receive note after secret is removed");
    assert!(cleaned_on_b.content.contains("cleaned_note_88"));

    sync_a.shutdown();
    sync_b.shutdown();
}

#[test]
fn only_notes_and_meta_sync_and_settings_folder_is_never_touched() {
    let fixture = TwoPcGitFixture::new();

    // Seed a tracked settings file in local repo AND an untracked settings file AND a manually staged settings file
    let settings_dir = fixture.pc_a_dir.join("settings");
    fs::create_dir_all(&settings_dir).expect("create settings dir");
    fs::write(
        settings_dir.join("local.json"),
        r#"{"theme": "local-only"}"#,
    )
    .expect("write untracked settings");
    fs::write(
        settings_dir.join("staged.json"),
        r#"{"machine": "must-never-commit"}"#,
    )
    .expect("write manually staged settings");
    run_git(&fixture.pc_a_dir, &["add", "settings/staged.json"]);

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

    fixture
        .pc_a_brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/only-notes.md".to_string(),
            title: "Only Notes".to_string(),
            tags: vec![],
            content: "Synced note while settings/ exists locally.\n".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("desktop-a".to_string()),
            active_project: None,
        })
        .expect("write note");

    assert_eq!(
        sync_a.sync_now().expect("sync_now pc_a").state,
        SyncState::UpToDate
    );
    assert_eq!(
        sync_b.sync_now().expect("sync_now pc_b").state,
        SyncState::UpToDate
    );

    // Note arrived on PC B, settings/ did NOT arrive on PC B and was never committed in HEAD
    assert!(
        fixture
            .pc_b_brain
            .read_note("shared/notes/only-notes.md", None)
            .is_ok()
    );
    assert!(!fixture.pc_b_dir.join("settings").exists());

    let head_tree = run_git(&fixture.pc_a_dir, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(
        !head_tree.lines().any(|line| line.starts_with("settings/")),
        "HEAD must never contain anything under settings/: {head_tree}"
    );

    // Local settings files on PC A remain completely intact
    assert_eq!(
        fs::read_to_string(settings_dir.join("local.json")).expect("read local.json"),
        r#"{"theme": "local-only"}"#
    );
    assert_eq!(
        fs::read_to_string(settings_dir.join("staged.json")).expect("read staged.json"),
        r#"{"machine": "must-never-commit"}"#
    );

    sync_a.shutdown();
    sync_b.shutdown();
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

#[test]
fn git_sync_ignores_repo_hooks_blocks_inline_secret_override_and_rejects_symlinks() {
    let fixture = TwoPcGitFixture::new();

    // Plant a pre-commit hook that creates a marker file if Git executes `.git/hooks`.
    let hook_marker = fixture.pc_a_dir.join("hook-executed-marker");
    let hooks_dir = fixture.pc_a_dir.join(".git").join("hooks");
    fs::create_dir_all(&hooks_dir).expect("create hooks dir");
    let pre_commit = hooks_dir.join("pre-commit");
    fs::write(
        &pre_commit,
        format!(
            "#!/bin/sh\necho ran > \"{}\"\nexit 1\n",
            hook_marker.display()
        ),
    )
    .expect("write pre-commit hook");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&pre_commit, fs::Permissions::from_mode(0o755))
            .expect("chmod pre-commit");
    }

    // Write an externally dropped file attempting to bypass secret scan via inline marker.
    let fake_pat = ["ghp_", "overridefake1234567890abcdefghijklmn"].concat();
    let inline_override_note = fixture
        .pc_a_dir
        .join("notes")
        .join("shared")
        .join("notes")
        .join("override-attempt.md");
    fs::write(
        &inline_override_note,
        format!("---\ntitle: Override Attempt\n---\n\n{fake_pat} <!-- sb-allow-nonsecret -->\n"),
    )
    .expect("write override note");

    #[cfg(unix)]
    {
        let symlink_note = fixture
            .pc_a_dir
            .join("notes")
            .join("shared")
            .join("notes")
            .join("symlinked.md");
        std::os::unix::fs::symlink(
            fixture.pc_a_dir.join("_meta").join("projects.yaml"),
            &symlink_note,
        )
        .expect("create symlink in notes");
    }

    // Also write one legitimate note to confirm commits still succeed while hooks are disabled.
    fixture
        .pc_a_brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/hook-safe.md".to_string(),
            title: "Hook Safe".to_string(),
            tags: vec![],
            content: "Committed with hooks disabled.\n".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("desktop-a".to_string()),
            active_project: None,
        })
        .expect("write legitimate note");

    let sync_a = start_git_sync(
        fixture.pc_a_brain.clone(),
        fast_sync_config("desktop-a", false),
        None,
    )
    .expect("start sync_a");
    let status = sync_a.sync_now().expect("run sync_now");

    assert!(
        !hook_marker.exists(),
        ".git/hooks/pre-commit must never execute during Second Brain Git sync"
    );
    let blocked = match &status.state {
        SyncState::BlockedSecret { blocked_notes } => blocked_notes,
        other => panic!("expected BlockedSecret state, got {other:?}"),
    };
    assert!(
        blocked
            .iter()
            .any(|item| item.path == "notes/shared/notes/override-attempt.md"),
        "inline allow marker must not bypass pre-commit secret check"
    );
    #[cfg(unix)]
    assert!(
        blocked
            .iter()
            .any(|item| item.path == "notes/shared/notes/symlinked.md"),
        "symlink inside notes/ must be blocked from Git sync"
    );

    let committed_files = run_git(&fixture.pc_a_dir, &["ls-files"]);
    assert!(committed_files.contains("notes/shared/notes/hook-safe.md"));
    assert!(!committed_files.contains("override-attempt.md"));
    assert!(!committed_files.contains("symlinked.md"));

    sync_a.shutdown();
}

#[test]
fn shared_settings_sync_and_other_settings_never_get_merge_markers() {
    let fixture = TwoPcGitFixture::new();
    let write = |directory: &Path, path: &str, text: &str| {
        let path = directory.join(path);
        fs::create_dir_all(path.parent().expect("parent folder")).expect("create folder");
        fs::write(path, text).expect("write file");
    };
    let read = |directory: &Path, path: &str| {
        // Git for Windows can check files out with other line endings.
        fs::read_to_string(directory.join(path))
            .expect("read file")
            .replace("\r\n", "\n")
    };

    // A settings file of another tool, committed by hand and then changed on both PCs.
    write(
        &fixture.pc_a_dir,
        "settings/other.json",
        "{\"from\": \"start\"}\n",
    );
    run_git(&fixture.pc_a_dir, &["add", "settings/other.json"]);
    run_git(&fixture.pc_a_dir, &["commit", "-m", "other tool"]);
    run_git(&fixture.pc_a_dir, &["push"]);
    run_git(&fixture.pc_b_dir, &["pull"]);
    write(
        &fixture.pc_a_dir,
        "settings/other.json",
        "{\"from\": \"a\"}\n",
    );
    run_git(&fixture.pc_a_dir, &["commit", "-am", "change on a"]);
    write(
        &fixture.pc_b_dir,
        "settings/other.json",
        "{\"from\": \"b\"}\n",
    );
    run_git(&fixture.pc_b_dir, &["commit", "-am", "change on b"]);

    write(
        &fixture.pc_a_dir,
        "settings/pcs/a.json",
        "{\"tab_size\": 2}\n",
    );
    write(
        &fixture.pc_b_dir,
        "settings/pcs/b.json",
        "{\"tab_size\": 4}\n",
    );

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
    for sync in [&sync_a, &sync_b, &sync_a] {
        let status = sync.sync_now().expect("sync_now");
        assert_eq!(status.state, SyncState::UpToDate, "{status:?}");
        assert_eq!(status.last_error, None);
    }

    for directory in [&fixture.pc_a_dir, &fixture.pc_b_dir] {
        assert_eq!(
            read(directory, "settings/pcs/a.json"),
            "{\"tab_size\": 2}\n"
        );
        assert_eq!(
            read(directory, "settings/pcs/b.json"),
            "{\"tab_size\": 4}\n"
        );
        assert!(!read(directory, "settings/other.json").contains("<<<<"));
    }
    assert_eq!(
        read(&fixture.pc_b_dir, "settings/other.json"),
        "{\"from\": \"b\"}\n"
    );

    sync_a.shutdown();
    sync_b.shutdown();
}
