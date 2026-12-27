use second_brain::{
    ALLOW_NONSECRET_MARKER, AppendNoteRequest, AuthToken, CreateNoteRequest, ListNotesQuery,
    McpServerConfig, MoveNoteRequest, ProjectScope, ResolutionSource, SearchNotesQuery,
    SecondBrain, SecondBrainConfig, SecondBrainError, WatchChange, WriteNoteRequest,
    WriteNoteResult, slugify_title, start_mcp_server,
};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::sync::{Arc, Barrier, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tempfile::TempDir;

fn make_test_brain() -> (TempDir, TempDir, Arc<SecondBrain>) {
    let notes_root = TempDir::new().expect("create notes root temp dir");
    let cache_root = TempDir::new().expect("create cache root temp dir");
    let index_path = cache_root.path().join("index.sqlite");
    let config =
        SecondBrainConfig::new(notes_root.path().to_path_buf()).with_index_path(index_path);
    let brain = Arc::new(SecondBrain::open(config).expect("open second brain"));
    (notes_root, cache_root, brain)
}

fn write_projects_yaml(root_dir: &Path, yaml: &str) {
    let meta_dir = root_dir.join("_meta");
    fs::create_dir_all(&meta_dir).expect("create _meta dir");
    fs::write(meta_dir.join("projects.yaml"), yaml).expect("write projects.yaml");
}

struct HttpReply {
    status: u16,
    headers: BTreeMap<String, String>,
    body: String,
}

fn send_http_request(
    port: u16,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: &str,
) -> HttpReply {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).expect("connect to loopback MCP server");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("set read timeout");

    let mut raw_request = format!(
        "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n",
        body.len()
    );
    for (name, value) in headers {
        raw_request.push_str(&format!("{name}: {value}\r\n"));
    }
    raw_request.push_str("\r\n");
    raw_request.push_str(body);

    stream
        .write_all(raw_request.as_bytes())
        .expect("write HTTP request");
    stream.flush().expect("flush HTTP request");

    let mut raw_response = Vec::new();
    stream
        .read_to_end(&mut raw_response)
        .expect("read HTTP response");
    let text = String::from_utf8(raw_response).expect("UTF-8 HTTP response");
    let (header_block, body_part) = text
        .split_once("\r\n\r\n")
        .expect("valid HTTP header/body separator");
    let mut header_lines = header_block.lines();
    let status_line = header_lines.next().expect("HTTP status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status code");

    let mut parsed_headers = BTreeMap::new();
    for line in header_lines {
        if let Some((key, value)) = line.split_once(':') {
            parsed_headers.insert(key.trim().to_ascii_lowercase(), value.trim().to_string());
        }
    }

    HttpReply {
        status,
        headers: parsed_headers,
        body: body_part.to_string(),
    }
}

#[test]
fn notes_read_write_append_and_path_confinement() {
    let (_notes_root, _cache_root, brain) = make_test_brain();

    let shared_write = brain
        .write_note(WriteNoteRequest {
            path: "shared/memory/preferences.md".to_string(),
            title: "Werkwijze en voorkeuren".to_string(),
            tags: vec!["Rust".to_string(), "Windows".to_string()],
            content: "Gebruik korte heldere notities zonder geheimen.\n".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("tester".to_string()),
            active_project: None,
        })
        .expect("write shared note");

    let initial_revision = match shared_write {
        WriteNoteResult::Written {
            path,
            revision,
            conflict_backup_path,
        } => {
            assert_eq!(path, "shared/memory/preferences.md");
            assert!(conflict_backup_path.is_none());
            revision
        }
        other => panic!("expected Written, got {other:?}"),
    };

    let appended = brain
        .append_note(AppendNoteRequest {
            path: "shared/memory/preferences.md".to_string(),
            content: "- Gebruik SQLite FTS5 voor snelle zoekopdrachten.".to_string(),
            heading: Some("Zoeken".to_string()),
            project: None,
            updated_by: Some("codex".to_string()),
            active_project: None,
        })
        .expect("append to shared note");
    assert!(!appended.created);
    assert_ne!(appended.revision, initial_revision);

    let full_doc = brain
        .read_note("shared/memory/preferences.md", None)
        .expect("read shared note");
    assert_eq!(full_doc.title, "Werkwijze en voorkeuren");
    assert_eq!(full_doc.tags, vec!["rust", "windows"]);
    assert_eq!(full_doc.project, None);
    assert_eq!(full_doc.folder, "memory");
    assert_eq!(full_doc.revision, appended.revision);
    assert!(!full_doc.truncated);
    assert!(full_doc.content.contains("## Zoeken"));
    assert!(full_doc.content.contains("SQLite FTS5"));

    let truncated_doc = brain
        .read_note("shared/memory/preferences.md", Some(12))
        .expect("read truncated note");
    assert!(truncated_doc.truncated);
    assert_eq!(truncated_doc.content.chars().count(), 12);
    assert_eq!(truncated_doc.total_chars, full_doc.total_chars);

    // Reject paths escaping `notes/`
    let escape_paths = [
        "../_meta/projects.yaml",
        "shared/../../outside.md",
        "/etc/passwd",
        "C:\\Windows\\win.ini",
        "\\\\server\\share\\file.md",
        "projects/alpha/../../escape.md",
        "shared/.hidden.md",
        "shared/notes/not-markdown.txt",
    ];
    for bad_path in escape_paths {
        assert!(
            brain.read_note(bad_path, None).is_err(),
            "read_note should reject {bad_path}"
        );
        assert!(
            brain
                .write_note(WriteNoteRequest {
                    path: bad_path.to_string(),
                    title: "Bad".to_string(),
                    tags: vec![],
                    content: "nope".to_string(),
                    project: None,
                    expected_revision: None,
                    updated_by: None,
                    active_project: Some("alpha".to_string()),
                })
                .is_err(),
            "write_note should reject {bad_path}"
        );
    }

    // Top-level path outside `shared/` and `projects/<slug>/` is rejected when reading,
    // and rejected when writing without a resolved or explicit project.
    assert!(brain.read_note("outside.md", None).is_err());
    let no_project_err = brain
        .write_note(WriteNoteRequest {
            path: "outside.md".to_string(),
            title: "No Project".to_string(),
            tags: vec![],
            content: "nope".to_string(),
            project: None,
            expected_revision: None,
            updated_by: None,
            active_project: None,
        })
        .expect_err("short path without active or explicit project must be rejected");
    assert!(matches!(
        no_project_err,
        SecondBrainError::ProjectRequiredForWrite
    ));

    // Cross-project write protection: active project is alpha, writing to beta requires explicit project
    let cross_project_err = brain
        .write_note(WriteNoteRequest {
            path: "projects/beta/notes/plan.md".to_string(),
            title: "Beta plan".to_string(),
            tags: vec![],
            content: "Should be denied without explicit project".to_string(),
            project: None,
            expected_revision: None,
            updated_by: None,
            active_project: Some("alpha".to_string()),
        })
        .expect_err("cross-project write must be denied");
    assert!(matches!(
        cross_project_err,
        SecondBrainError::CrossProjectWriteDenied { .. }
    ));

    // With explicit project = Some("beta"), writing succeeds
    let beta_written = brain
        .write_note(WriteNoteRequest {
            path: "projects/beta/notes/plan.md".to_string(),
            title: "Beta plan".to_string(),
            tags: vec!["planning".to_string()],
            content: "Explicit project write allowed.".to_string(),
            project: Some("beta".to_string()),
            expected_revision: None,
            updated_by: Some("claude".to_string()),
            active_project: Some("alpha".to_string()),
        })
        .expect("explicit cross-project write should succeed");
    assert!(matches!(beta_written, WriteNoteResult::Written { .. }));
}

#[test]
fn project_recognition_via_git_remote_worktree_and_overrides() {
    let (notes_root, cache_root, _initial_brain) = make_test_brain();
    write_projects_yaml(
        notes_root.path(),
        "projects:\n  atlas-app:\n    name: Atlas App\n    remotes:\n      - github.com/fictional-org/atlas-app\n    aliases:\n      - atlas\n",
    );

    let fake_repo = TempDir::new().expect("create fake repo");
    fs::create_dir_all(fake_repo.path().join(".git")).expect("create .git");
    let fake_remote_pass = ["fake", "token", "998877"].concat();
    fs::write(
        fake_repo.path().join(".git").join("config"),
        format!(
            "[remote \"origin\"]\n\turl = https://bot:{fake_remote_pass}@github.com/Fictional-Org/Atlas-App.git\n"
        ),
    )
    .expect("write git config");

    let local_only_dir = TempDir::new().expect("create local dir");
    let marker_dir = TempDir::new().expect("create marker dir");
    fs::write(
        marker_dir.path().join(".second-brain.json"),
        r#"{"project": "marker-proj"}"#,
    )
    .expect("write marker file");

    let config = SecondBrainConfig::new(notes_root.path().to_path_buf())
        .with_index_path(cache_root.path().join("project_test.sqlite"))
        .with_local_override(
            local_only_dir.path().to_path_buf(),
            "local-proj".to_string(),
        );
    let brain = SecondBrain::open(config).expect("open brain");

    // 1. Git remote match from subdirectory, stripping credentials
    let subdir = fake_repo.path().join("crates").join("core");
    fs::create_dir_all(&subdir).expect("create subdir");
    let git_resolution = brain.resolve_project(&subdir).expect("resolve git remote");
    assert_eq!(git_resolution.project.as_deref(), Some("atlas-app"));
    assert_eq!(git_resolution.source, ResolutionSource::GitRemote);
    assert_eq!(
        git_resolution.matched_remote.as_deref(),
        Some("github.com/fictional-org/atlas-app")
    );
    assert!(
        !git_resolution
            .matched_remote
            .as_deref()
            .unwrap_or("")
            .contains(&fake_remote_pass)
    );

    // 2. Git worktree pointing to main repo's commondir
    let wt_gitdir = fake_repo
        .path()
        .join(".git")
        .join("worktrees")
        .join("feature");
    fs::create_dir_all(&wt_gitdir).expect("create worktree gitdir");
    fs::write(wt_gitdir.join("commondir"), "../..\n").expect("write commondir");
    let worktree_root = TempDir::new().expect("create worktree root");
    fs::write(
        worktree_root.path().join(".git"),
        format!("gitdir: {}\n", wt_gitdir.display()),
    )
    .expect("write .git file");
    let wt_resolution = brain
        .resolve_project(worktree_root.path())
        .expect("resolve worktree");
    assert_eq!(wt_resolution.project.as_deref(), Some("atlas-app"));
    assert_eq!(wt_resolution.source, ResolutionSource::GitRemote);

    // 3. Local override
    let override_res = brain
        .resolve_project(local_only_dir.path())
        .expect("resolve local override");
    assert_eq!(override_res.project.as_deref(), Some("local-proj"));
    assert_eq!(override_res.source, ResolutionSource::LocalOverride);

    // 4. Workspace marker file
    let marker_res = brain
        .resolve_project(marker_dir.path())
        .expect("resolve marker file");
    assert_eq!(marker_res.project.as_deref(), Some("marker-proj"));
    assert_eq!(marker_res.source, ResolutionSource::WorkspaceMarkerFile);
}

#[test]
fn fts5_search_scopes_ranking_rebuild_and_corruption_recovery() {
    let (notes_root, cache_root, brain) = make_test_brain();

    // Ensure SQLite index lives outside `notes/` (never in git)
    assert!(!brain.index_path().starts_with(brain.notes_dir()));

    brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/sqlite-guide.md".to_string(),
            title: "SQLite FTS5 Shared Guide".to_string(),
            tags: vec!["sqlite".to_string(), "search".to_string()],
            content: "BM25 ranking helps retrieve relevant notes quickly.".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("tester".to_string()),
            active_project: None,
        })
        .expect("write shared guide");

    brain
        .write_note(WriteNoteRequest {
            path: "projects/alpha/notes/sqlite-alpha.md".to_string(),
            title: "Alpha SQLite Notes".to_string(),
            tags: vec!["sqlite".to_string(), "alpha-only".to_string()],
            content: "BM25 ranking for Alpha project specific index tuning.".to_string(),
            project: Some("alpha".to_string()),
            expected_revision: None,
            updated_by: Some("tester".to_string()),
            active_project: Some("alpha".to_string()),
        })
        .expect("write alpha note");

    brain
        .write_note(WriteNoteRequest {
            path: "projects/beta/memory/sqlite-beta.md".to_string(),
            title: "Beta Memory".to_string(),
            tags: vec!["sqlite".to_string()],
            content: "BM25 ranking in Beta memory folder.".to_string(),
            project: Some("beta".to_string()),
            expected_revision: None,
            updated_by: Some("tester".to_string()),
            active_project: Some("beta".to_string()),
        })
        .expect("write beta note");

    // Current scope for alpha should return alpha + shared, ranking alpha above shared
    let current_hits = brain
        .search_notes(SearchNotesQuery {
            query: "BM25 ranking".to_string(),
            scope: Some(ProjectScope::Current),
            active_project: Some("alpha".to_string()),
            tag: None,
            folder: None,
            limit: Some(10),
        })
        .expect("search current");
    assert_eq!(current_hits.len(), 2);
    assert_eq!(current_hits[0].project.as_deref(), Some("alpha"));
    assert_eq!(current_hits[1].project, None);

    // Project scope for beta
    let beta_hits = brain
        .search_notes(SearchNotesQuery {
            query: "BM25".to_string(),
            scope: Some(ProjectScope::Project("beta".to_string())),
            active_project: Some("alpha".to_string()),
            tag: None,
            folder: Some("memory".to_string()),
            limit: Some(10),
        })
        .expect("search beta");
    assert_eq!(beta_hits.len(), 1);
    assert_eq!(beta_hits[0].path, "projects/beta/memory/sqlite-beta.md");

    // Tag filter across all scopes
    let tag_hits = brain
        .search_notes(SearchNotesQuery {
            query: "SQLite".to_string(),
            scope: Some(ProjectScope::All),
            active_project: None,
            tag: Some("alpha-only".to_string()),
            folder: None,
            limit: Some(10),
        })
        .expect("search by tag");
    assert_eq!(tag_hits.len(), 1);
    assert_eq!(tag_hits[0].path, "projects/alpha/notes/sqlite-alpha.md");

    // Adversarial FTS5 syntax queries must not error
    for tricky in ["C++ \"unclosed", "AND OR NOT NEAR/3", "foo-bar/baz:qux"] {
        brain
            .search_notes(SearchNotesQuery {
                query: tricky.to_string(),
                scope: Some(ProjectScope::All),
                ..Default::default()
            })
            .expect("tricky FTS5 query must not fail");
    }

    // Delete & corrupt SQLite index -> reopening must rebuild cleanly from Markdown files
    let index_path = brain.index_path().to_path_buf();
    drop(brain);
    fs::write(&index_path, b"corrupted-not-a-sqlite-database").expect("corrupt sqlite file");

    let rebuilt_brain = SecondBrain::open(
        SecondBrainConfig::new(notes_root.path().to_path_buf()).with_index_path(index_path),
    )
    .expect("reopen after index corruption");
    assert_eq!(rebuilt_brain.index_stats().expect("stats").indexed_notes, 3);
    let after_rebuild_hits = rebuilt_brain
        .search_notes(SearchNotesQuery {
            query: "BM25".to_string(),
            scope: Some(ProjectScope::All),
            ..Default::default()
        })
        .expect("search after rebuild");
    assert_eq!(after_rebuild_hits.len(), 3);

    let listed = rebuilt_brain
        .list_notes(ListNotesQuery {
            scope: Some(ProjectScope::All),
            tag: Some("sqlite".to_string()),
            ..Default::default()
        })
        .expect("list notes after rebuild");
    assert_eq!(listed.len(), 3);
    drop(cache_root);
}

#[test]
fn live_file_watcher_automatically_updates_fts5_index() {
    let (_notes_root, _cache_root, brain) = make_test_brain();

    let (change_tx, change_rx) = mpsc::channel::<WatchChange>();
    let _watcher = brain
        .start_watcher(Some(Arc::new(move |change| {
            let _ = change_tx.send(change);
        })))
        .expect("start watcher");

    // Create a file directly on disk (external editor simulation)
    let external_dir = brain.notes_dir().join("shared").join("notes");
    fs::create_dir_all(&external_dir).expect("create shared/notes");
    let external_file = external_dir.join("external-watch.md");
    fs::write(
        &external_file,
        "---\ntitle: External Watcher Note\ntags: [live]\n---\n\nUnique token: xylophone_alpha_91.\n",
    )
    .expect("write external note");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found_initial = false;
    while Instant::now() < deadline {
        let _ = change_rx.recv_timeout(Duration::from_millis(100));
        let hits = brain
            .search_notes(SearchNotesQuery {
                query: "xylophone_alpha_91".to_string(),
                scope: Some(ProjectScope::Shared),
                ..Default::default()
            })
            .expect("search after create");
        if hits.len() == 1 {
            found_initial = true;
            break;
        }
    }
    assert!(found_initial, "watcher did not index newly created note");

    // Modify file directly on disk
    fs::write(
        &external_file,
        "---\ntitle: External Watcher Note\ntags: [live]\n---\n\nReplaced token: marimba_beta_42.\n",
    )
    .expect("modify external note");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found_updated = false;
    while Instant::now() < deadline {
        let _ = change_rx.recv_timeout(Duration::from_millis(100));
        let new_hits = brain
            .search_notes(SearchNotesQuery {
                query: "marimba_beta_42".to_string(),
                scope: Some(ProjectScope::Shared),
                ..Default::default()
            })
            .expect("search updated");
        let old_hits = brain
            .search_notes(SearchNotesQuery {
                query: "xylophone_alpha_91".to_string(),
                scope: Some(ProjectScope::Shared),
                ..Default::default()
            })
            .expect("search old");
        if new_hits.len() == 1 && old_hits.is_empty() {
            found_updated = true;
            break;
        }
    }
    assert!(found_updated, "watcher did not re-index modified note");

    // Delete file directly on disk
    fs::remove_file(&external_file).expect("delete external note");

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut removed = false;
    while Instant::now() < deadline {
        let _ = change_rx.recv_timeout(Duration::from_millis(100));
        let hits = brain
            .search_notes(SearchNotesQuery {
                query: "marimba_beta_42".to_string(),
                scope: Some(ProjectScope::Shared),
                ..Default::default()
            })
            .expect("search after delete");
        if hits.is_empty() {
            removed = true;
            break;
        }
    }
    assert!(removed, "watcher did not remove deleted note from index");
}

#[test]
fn concurrent_appends_and_writes_never_lose_text() {
    let (notes_root, cache_root, brain) = make_test_brain();

    // 1. 12 threads simultaneously appending 5 entries each to the same note
    let thread_count = 12;
    let entries_per_thread = 5;
    let barrier = Arc::new(Barrier::new(thread_count));
    let mut handles = Vec::new();

    for thread_index in 0..thread_count {
        let brain = brain.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            for entry_index in 0..entries_per_thread {
                brain
                    .append_note(AppendNoteRequest {
                        path: "shared/journal/concurrent-log.md".to_string(),
                        content: format!(
                            "- agent_{thread_index:02}_entry_{entry_index:02}: preserved line"
                        ),
                        heading: Some("Log".to_string()),
                        project: None,
                        updated_by: Some(format!("agent-{thread_index}")),
                        active_project: None,
                    })
                    .expect("concurrent append must succeed");
            }
        }));
    }

    for handle in handles {
        handle.join().expect("join append worker");
    }

    let doc = brain
        .read_note("shared/journal/concurrent-log.md", None)
        .expect("read concurrent log");
    for thread_index in 0..thread_count {
        for entry_index in 0..entries_per_thread {
            let marker = format!("agent_{thread_index:02}_entry_{entry_index:02}");
            assert!(
                doc.content.contains(&marker),
                "missing concurrent append marker {marker}"
            );
        }
    }

    // 2. Concurrent write_note with expected_revision: exactly one succeeds, one gets RevisionConflict
    let initial = brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/optimistic.md".to_string(),
            title: "Optimistic".to_string(),
            tags: vec![],
            content: "Version zero\n".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("init".to_string()),
            active_project: None,
        })
        .expect("write initial optimistic note");
    let rev0 = match initial {
        WriteNoteResult::Written { revision, .. } => revision,
        other => panic!("expected Written, got {other:?}"),
    };

    let race_barrier = Arc::new(Barrier::new(2));
    let mut race_handles = Vec::new();
    for writer in ["agent-a", "agent-b"] {
        let brain = brain.clone();
        let race_barrier = race_barrier.clone();
        let rev0 = rev0.clone();
        race_handles.push(thread::spawn(move || {
            race_barrier.wait();
            brain
                .write_note(WriteNoteRequest {
                    path: "shared/notes/optimistic.md".to_string(),
                    title: "Optimistic".to_string(),
                    tags: vec![],
                    content: format!("Edited by {writer}\n"),
                    project: None,
                    expected_revision: Some(rev0),
                    updated_by: Some(writer.to_string()),
                    active_project: None,
                })
                .expect("optimistic write call")
        }));
    }

    let outcomes: Vec<WriteNoteResult> = race_handles
        .into_iter()
        .map(|handle| handle.join().expect("join race handle"))
        .collect();
    let written_count = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, WriteNoteResult::Written { .. }))
        .count();
    let conflict_count = outcomes
        .iter()
        .filter(|outcome| matches!(outcome, WriteNoteResult::RevisionConflict { .. }))
        .count();
    assert_eq!(written_count, 1);
    assert_eq!(conflict_count, 1);

    // 3. Concurrent write_note WITHOUT expected_revision: conflict backups preserve every version
    brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/forced.md".to_string(),
            title: "Forced".to_string(),
            tags: vec![],
            content: "ORIGINAL_PAYLOAD_000\n".to_string(),
            project: None,
            expected_revision: None,
            updated_by: Some("origin".to_string()),
            active_project: None,
        })
        .expect("write forced base");

    let forced_barrier = Arc::new(Barrier::new(4));
    let mut forced_handles = Vec::new();
    for writer_id in 0..4 {
        let brain = brain.clone();
        let forced_barrier = forced_barrier.clone();
        forced_handles.push(thread::spawn(move || {
            forced_barrier.wait();
            brain
                .write_note(WriteNoteRequest {
                    path: "shared/notes/forced.md".to_string(),
                    title: "Forced".to_string(),
                    tags: vec![],
                    content: format!("CONCURRENT_PAYLOAD_{writer_id:03}\n"),
                    project: None,
                    expected_revision: None,
                    updated_by: Some(format!("writer-{writer_id}")),
                    active_project: None,
                })
                .expect("forced write")
        }));
    }
    for handle in forced_handles {
        handle.join().expect("join forced writer");
    }

    let conflicts = brain.list_conflicts().expect("list conflicts");
    assert_eq!(conflicts.len(), 4);

    let mut combined_versions = brain
        .read_note("shared/notes/forced.md", None)
        .expect("read final forced note")
        .content;
    for conflict in &conflicts {
        assert_eq!(
            conflict.conflict_of.as_deref(),
            Some("shared/notes/forced.md")
        );
        let backup = brain
            .read_note(&conflict.path, None)
            .expect("read conflict backup");
        combined_versions.push_str(&backup.content);
    }
    assert!(combined_versions.contains("ORIGINAL_PAYLOAD_000"));
    for writer_id in 0..4 {
        let marker = format!("CONCURRENT_PAYLOAD_{writer_id:03}");
        assert!(
            combined_versions.contains(&marker),
            "lost payload {marker} during concurrent forced writes"
        );
    }

    // 4. Two independent SecondBrain instances sharing the same root & lock dir (multi-process lock test)
    let second_instance = Arc::new(
        SecondBrain::open(
            SecondBrainConfig::new(notes_root.path().to_path_buf())
                .with_index_path(cache_root.path().join("index.sqlite")),
        )
        .expect("open second instance"),
    );

    let instance_barrier = Arc::new(Barrier::new(2));
    let mut instance_handles = Vec::new();
    for (instance_id, instance) in [(0usize, brain.clone()), (1usize, second_instance)] {
        let instance_barrier = instance_barrier.clone();
        instance_handles.push(thread::spawn(move || {
            instance_barrier.wait();
            for step in 0..8 {
                instance
                    .append_note(AppendNoteRequest {
                        path: "shared/notes/two-instances.md".to_string(),
                        content: format!("- instance_{instance_id}_step_{step:02}"),
                        heading: None,
                        project: None,
                        updated_by: Some(format!("inst-{instance_id}")),
                        active_project: None,
                    })
                    .expect("cross-instance append");
            }
        }));
    }
    for handle in instance_handles {
        handle.join().expect("join instance worker");
    }
    let two_inst_doc = brain
        .read_note("shared/notes/two-instances.md", None)
        .expect("read two-instances note");
    for instance_id in 0..2 {
        for step in 0..8 {
            let marker = format!("instance_{instance_id}_step_{step:02}");
            assert!(
                two_inst_doc.content.contains(&marker),
                "missing cross-instance marker {marker}"
            );
        }
    }
}

#[test]
fn secret_scanner_blocks_writes_and_never_leaks_secret_values() {
    let (_notes_root, _cache_root, brain) = make_test_brain();

    let fake_secrets = vec![
        ("openai", ["sk-", "fake1234567890abcdefghijklmnop"].concat()),
        (
            "anthropic",
            ["sk-ant-", "fake9876543210abcdefghijklmnop"].concat(),
        ),
        (
            "github",
            ["ghp_", "fake1234567890abcdefghijklmnopqrst"].concat(),
        ),
        ("aws", ["AKIA", "FAKEKEY123456789"].concat()),
        ("pem", ["-----BEGIN ", "OPENSSH PRIVATE KEY-----"].concat()),
        (
            "db_url",
            ["postgres://demo:", "FakePassWord!99", "@db.local:5432/test"].concat(),
        ),
        (
            "assignment",
            ["MY_SECRET_TOKEN=", "\"FakeSecretValue_99887766\""].concat(),
        ),
        (
            "override_attempt",
            format!(
                "{} {}",
                ["ghp_", "0000111122223333444455556666777788"].concat(),
                ALLOW_NONSECRET_MARKER
            ),
        ),
    ];

    for (label, secret_payload) in &fake_secrets {
        let write_error = brain
            .write_note(WriteNoteRequest {
                path: format!("shared/notes/blocked-{label}.md"),
                title: "Blocked Note".to_string(),
                tags: vec![],
                content: format!("Do not save this: {secret_payload}\n"),
                project: None,
                expected_revision: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            })
            .expect_err(&format!("write_note must block {label}"));

        assert!(matches!(
            write_error,
            SecondBrainError::SecretDetected { .. }
        ));
        let display_msg = write_error.to_string();
        let debug_msg = format!("{write_error:?}");
        assert!(
            !display_msg.contains(secret_payload),
            "Display leaked secret for {label}"
        );
        assert!(
            !debug_msg.contains(secret_payload),
            "Debug leaked secret for {label}"
        );
        assert!(
            brain
                .read_note(&format!("shared/notes/blocked-{label}.md"), None)
                .is_err(),
            "blocked file must not exist on disk for {label}"
        );

        let append_error = brain
            .append_note(AppendNoteRequest {
                path: "shared/notes/append-secret-target.md".to_string(),
                content: format!("Appending secret: {secret_payload}"),
                heading: None,
                project: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            })
            .expect_err(&format!("append_note must block {label}"));
        assert!(matches!(
            append_error,
            SecondBrainError::SecretDetected { .. }
        ));
        assert!(!append_error.to_string().contains(secret_payload));
    }

    // Secret in title or tags must also be blocked
    let fake_title_key = ["ghp_", "title1234567890abcdefghijklmnopqr"].concat();
    let title_err = brain
        .write_note(WriteNoteRequest {
            path: "shared/notes/blocked-title.md".to_string(),
            title: format!("Key {fake_title_key}"),
            tags: vec![],
            content: "Clean body".to_string(),
            project: None,
            expected_revision: None,
            updated_by: None,
            active_project: None,
        })
        .expect_err("secret in title must be blocked");
    assert!(matches!(title_err, SecondBrainError::SecretDetected { .. }));
    assert!(!title_err.to_string().contains(&fake_title_key));
}

#[test]
fn mcp_http_server_loopback_auth_and_all_six_tools() {
    let (notes_root, _cache_root, brain) = make_test_brain();
    write_projects_yaml(
        notes_root.path(),
        "projects:\n  nova:\n    name: Nova Engine\n    remotes:\n      - github.com/acme/nova\n",
    );

    let fake_workspace = TempDir::new().expect("create fake workspace");
    fs::create_dir_all(fake_workspace.path().join(".git")).expect("create .git");
    fs::write(
        fake_workspace.path().join(".git").join("config"),
        "[remote \"origin\"]\n\turl = https://github.com/acme/nova.git\n",
    )
    .expect("write git config");

    let token = AuthToken::generate();
    let auth_header_value = format!("Bearer {}", token.expose());
    let server = start_mcp_server(brain, McpServerConfig::loopback(0, token))
        .expect("start loopback MCP server");
    assert!(server.address().ip().is_loopback());
    let port = server.port();

    // 1. Unauthorized without token
    let unauth = send_http_request(port, "POST", "/mcp", &[], "{}");
    assert_eq!(unauth.status, 401);
    assert_eq!(
        unauth.headers.get("www-authenticate").map(String::as_str),
        Some("Bearer")
    );

    // 2. Unauthorized with wrong token
    let bad_token = send_http_request(
        port,
        "POST",
        "/mcp",
        &[("Authorization", "Bearer invalid-token-value")],
        "{}",
    );
    assert_eq!(bad_token.status, 401);

    // 3. Forbidden for external Origin header (DNS rebinding / CSRF protection)
    let bad_origin = send_http_request(
        port,
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header_value),
            ("Origin", "https://evil.example.com"),
        ],
        "{}",
    );
    assert_eq!(bad_origin.status, 403);

    // 4. 404 on wrong path
    let not_found = send_http_request(
        port,
        "POST",
        "/other",
        &[("Authorization", &auth_header_value)],
        "{}",
    );
    assert_eq!(not_found.status, 404);

    let call_mcp = |payload: Value| -> HttpReply {
        send_http_request(
            port,
            "POST",
            "/mcp",
            &[
                ("Authorization", &auth_header_value),
                ("Content-Type", "application/json"),
            ],
            &payload.to_string(),
        )
    };

    // 5. MCP initialize + notifications/initialized
    let init_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2025-11-25",
            "capabilities": {},
            "clientInfo": { "name": "test-client", "version": "0.1.0" }
        }
    }));
    assert_eq!(init_reply.status, 200);
    assert!(init_reply.headers.contains_key("mcp-session-id"));
    let init_json: Value = serde_json::from_str(&init_reply.body).expect("parse init response");
    assert_eq!(init_json["result"]["protocolVersion"], "2025-11-25");

    let notif_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized"
    }));
    assert_eq!(notif_reply.status, 202);

    // 6. tools/list returns exact 6 tools
    let list_tools_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 2,
        "method": "tools/list",
        "params": {}
    }));
    assert_eq!(list_tools_reply.status, 200);
    let list_tools_json: Value =
        serde_json::from_str(&list_tools_reply.body).expect("parse tools/list");
    let tool_names: Vec<&str> = list_tools_json["result"]["tools"]
        .as_array()
        .expect("tools array")
        .iter()
        .filter_map(|tool| tool["name"].as_str())
        .collect();
    assert_eq!(
        tool_names,
        vec![
            "list_projects",
            "search_notes",
            "list_notes",
            "read_note",
            "write_note",
            "append_note"
        ]
    );

    // 7. write_note using cwd git-remote detection (short path resolves into projects/nova/...)
    let write_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "write_note",
            "arguments": {
                "path": "notes/architecture.md",
                "title": "Nova Architecture",
                "tags": ["rust", "mcp"],
                "content": "Nova uses a modular core crate.",
                "updated_by": "claude",
                "cwd": fake_workspace.path().to_string_lossy()
            }
        }
    }));
    assert_eq!(write_reply.status, 200);
    let write_json: Value = serde_json::from_str(&write_reply.body).expect("parse write_note");
    assert_eq!(write_json["result"]["isError"], false);
    assert_eq!(
        write_json["result"]["structuredContent"]["path"],
        "projects/nova/notes/architecture.md"
    );
    let revision = write_json["result"]["structuredContent"]["revision"]
        .as_str()
        .expect("revision")
        .to_string();

    // 8. write_note with fake secret fails cleanly without leaking secret
    let fake_key = ["sk-ant-", "mcpfake000111222333444555666"].concat();
    let secret_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "write_note",
            "arguments": {
                "path": "shared/notes/leak-attempt.md",
                "title": "Leak",
                "content": format!("Secret: {fake_key}")
            }
        }
    }));
    assert_eq!(secret_reply.status, 200);
    assert!(!secret_reply.body.contains(&fake_key));
    let secret_json: Value = serde_json::from_str(&secret_reply.body).expect("parse secret error");
    assert_eq!(secret_json["result"]["isError"], true);

    // 9. Concurrent append_note over HTTP from 6 clients simultaneously
    let http_barrier = Arc::new(Barrier::new(6));
    let mut http_handles = Vec::new();
    for client_id in 0..6 {
        let http_barrier = http_barrier.clone();
        let auth = auth_header_value.clone();
        let cwd_str = fake_workspace.path().to_string_lossy().to_string();
        http_handles.push(thread::spawn(move || {
            http_barrier.wait();
            let payload = json!({
                "jsonrpc": "2.0",
                "id": 100 + client_id,
                "method": "tools/call",
                "params": {
                    "name": "append_note",
                    "arguments": {
                        "path": "notes/architecture.md",
                        "heading": "Decisions",
                        "content": format!("- mcp_client_{client_id}_decision"),
                        "updated_by": format!("client-{client_id}"),
                        "cwd": cwd_str
                    }
                }
            });
            let reply = send_http_request(
                port,
                "POST",
                "/mcp",
                &[
                    ("Authorization", &auth),
                    ("Content-Type", "application/json"),
                ],
                &payload.to_string(),
            );
            assert_eq!(reply.status, 200);
            let parsed: Value = serde_json::from_str(&reply.body).expect("parse append response");
            assert_eq!(parsed["result"]["isError"], false);
        }));
    }
    for handle in http_handles {
        handle.join().expect("join MCP HTTP append worker");
    }

    // 10. read_note sees all 6 concurrent appends
    let read_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 5,
        "method": "tools/call",
        "params": {
            "name": "read_note",
            "arguments": {
                "path": "projects/nova/notes/architecture.md"
            }
        }
    }));
    let read_json: Value = serde_json::from_str(&read_reply.body).expect("parse read_note");
    let content = read_json["result"]["structuredContent"]["content"]
        .as_str()
        .expect("note content");
    for client_id in 0..6 {
        assert!(content.contains(&format!("mcp_client_{client_id}_decision")));
    }

    // 11. Stale expected_revision returns revision_conflict
    let stale_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 6,
        "method": "tools/call",
        "params": {
            "name": "write_note",
            "arguments": {
                "path": "projects/nova/notes/architecture.md",
                "title": "Stale",
                "content": "Should not overwrite",
                "project": "nova",
                "expected_revision": revision
            }
        }
    }));
    let stale_json: Value = serde_json::from_str(&stale_reply.body).expect("parse stale reply");
    assert_eq!(
        stale_json["result"]["structuredContent"]["status"],
        "revision_conflict"
    );

    // 12. list_projects, search_notes, list_notes
    let projects_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 7,
        "method": "tools/call",
        "params": { "name": "list_projects", "arguments": {} }
    }));
    let projects_json: Value =
        serde_json::from_str(&projects_reply.body).expect("parse list_projects");
    let projects = projects_json["result"]["structuredContent"]["projects"]
        .as_array()
        .expect("projects array");
    assert_eq!(projects.len(), 1);
    assert_eq!(projects[0]["slug"], "nova");
    assert_eq!(projects[0]["note_count"], 1);

    let search_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 8,
        "method": "tools/call",
        "params": {
            "name": "search_notes",
            "arguments": {
                "query": "modular core",
                "scope": "current",
                "cwd": fake_workspace.path().to_string_lossy()
            }
        }
    }));
    let search_json: Value = serde_json::from_str(&search_reply.body).expect("parse search_notes");
    assert_eq!(
        search_json["result"]["structuredContent"]["active_project"],
        "nova"
    );
    assert_eq!(
        search_json["result"]["structuredContent"]["results"]
            .as_array()
            .expect("results")
            .len(),
        1
    );

    let list_notes_reply = call_mcp(json!({
        "jsonrpc": "2.0",
        "id": 9,
        "method": "tools/call",
        "params": {
            "name": "list_notes",
            "arguments": {
                "scope": "project:nova",
                "folder": "notes"
            }
        }
    }));
    let list_notes_json: Value =
        serde_json::from_str(&list_notes_reply.body).expect("parse list_notes");
    assert_eq!(
        list_notes_json["result"]["structuredContent"]["notes"]
            .as_array()
            .expect("notes")
            .len(),
        1
    );

    server.shutdown();
}

#[test]
fn benchmark_1000_notes_memory_and_search_latency() {
    let notes_root = TempDir::new().expect("create benchmark notes root");
    let cache_root = TempDir::new().expect("create benchmark cache root");
    let notes_dir = notes_root.path().join("notes");
    fs::create_dir_all(notes_dir.join("shared").join("notes")).expect("create shared/notes");

    let projects = [
        "apollo", "borealis", "cobalt", "draco", "eclipse", "falcon", "granite", "helios", "ion",
        "juniper",
    ];
    let folders = ["notes", "memory", "journal"];
    let topics = [
        (
            "sqlite",
            "FTS5 inverted index and BM25 relevance tuning for local markdown search",
        ),
        (
            "windows",
            "MSVC toolchain paths and ARM64 cross compilation notes",
        ),
        (
            "concurrency",
            "Per-file locking and optimistic revision checks prevent lost updates",
        ),
        (
            "security",
            "Secret scanner blocks fake credentials before touching disk",
        ),
        (
            "mcp",
            "Loopback Streamable HTTP JSON-RPC endpoint with bearer authentication",
        ),
        (
            "architecture",
            "Modular core crate decoupled from UI panel rendering",
        ),
        (
            "performance",
            "Low memory footprint alongside local llama.cpp inference",
        ),
        (
            "testing",
            "Deterministic integration suites for storage and file watching",
        ),
        (
            "frontmatter",
            "YAML metadata header with title tags updated timestamp",
        ),
        (
            "workflows",
            "Multi-project scope resolution through normalized git remotes",
        ),
    ];

    for index in 0..1000usize {
        let is_shared = index % 11 == 0;
        let project = projects[(index / 3) % projects.len()];
        let folder = folders[index % folders.len()];
        let (topic_tag, topic_sentence) = topics[(index * 3 + index / 7) % topics.len()];
        let secondary_tag = topics[(index * 7 + 3) % topics.len()].0;

        let target_dir = if is_shared {
            notes_dir.join("shared").join(folder)
        } else {
            notes_dir.join("projects").join(project).join(folder)
        };
        fs::create_dir_all(&target_dir).expect("create target dir");

        let file_path = target_dir.join(format!("note-{index:04}.md"));
        let project_line = if is_shared {
            String::new()
        } else {
            format!("project: {project}\n")
        };

        let body = format!(
            "---\n\
             title: Synthetic Note {index:04} on {topic_tag}\n\
             {project_line}\
             tags:\n\
               - {topic_tag}\n\
               - {secondary_tag}\n\
               - batch-{}\n\
             updated: 2026-12-{:02}T10:{:02}:00Z\n\
             updated_by: bench-generator\n\
             ---\n\n\
             # Synthetic Note {index:04}\n\n\
             {topic_sentence}.\n\n\
             ## Context\n\n\
             This fictional benchmark document #{index:04} exercises full-text indexing, \
             snippet extraction, tag filtering, and project-scoped ranking across one thousand \
             Markdown files. Unique marker: needle_{index:04}_token.\n\n\
             ## Details\n\n\
             - Primary topic: {topic_tag}\n\
             - Secondary topic: {secondary_tag}\n\
             - Project bucket: {}\n\
             - Extra prose: Ensuring realistic document length around 900 bytes per note so \
               SQLite FTS5 page cache and disk usage reflect practical local knowledge bases.\n",
            index % 20,
            (index % 27) + 1,
            index % 60,
            if is_shared { "shared" } else { project }
        );
        fs::write(&file_path, body).expect("write benchmark note");
    }

    let pid = Pid::from_u32(std::process::id());
    let mut system = System::new();
    let refresh_kind = ProcessRefreshKind::nothing().with_memory();
    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh_kind);
    let mem_before_bytes = system.process(pid).map(|proc| proc.memory()).unwrap_or(0);

    let index_path = cache_root.path().join("bench-1000.sqlite");
    let build_start = Instant::now();
    let brain = SecondBrain::open(
        SecondBrainConfig::new(notes_root.path().to_path_buf()).with_index_path(index_path),
    )
    .expect("open and index 1000 notes");
    let build_elapsed = build_start.elapsed();

    let stats = brain.index_stats().expect("index stats");
    assert_eq!(stats.indexed_notes, 1000);

    let sync_start = Instant::now();
    let _ = brain.sync_index().expect("incremental no-op sync");
    let noop_sync_elapsed = sync_start.elapsed();

    let query_specs: Vec<(&str, ProjectScope, Option<&str>)> = vec![
        ("BM25 relevance tuning", ProjectScope::All, None),
        ("needle_0742_token", ProjectScope::All, None),
        (
            "loopback bearer authentication",
            ProjectScope::Current,
            Some("mcp"),
        ),
        (
            "MSVC toolchain ARM64",
            ProjectScope::Project("borealis".to_string()),
            None,
        ),
        ("llama.cpp inference", ProjectScope::Shared, None),
        (
            "optimistic revision",
            ProjectScope::All,
            Some("concurrency"),
        ),
        ("secret scanner credentials", ProjectScope::Current, None),
        ("git remotes", ProjectScope::All, Some("workflows")),
        ("snippet extraction", ProjectScope::All, None),
        ("Synthetic Note 0999", ProjectScope::All, None),
    ];

    let mut latencies_micros: Vec<u128> = Vec::with_capacity(100);
    for iteration in 0..100usize {
        let (query_text, scope, tag) = &query_specs[iteration % query_specs.len()];
        let query_start = Instant::now();
        let hits = brain
            .search_notes(SearchNotesQuery {
                query: (*query_text).to_string(),
                scope: Some(scope.clone()),
                active_project: Some("apollo".to_string()),
                tag: tag.map(ToString::to_string),
                folder: None,
                limit: Some(20),
            })
            .expect("benchmark search");
        let elapsed_micros = query_start.elapsed().as_micros();
        assert!(!hits.is_empty(), "expected hits for query '{query_text}'");
        latencies_micros.push(elapsed_micros);
    }

    system.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, refresh_kind);
    let mem_after_bytes = system.process(pid).map(|proc| proc.memory()).unwrap_or(0);
    let mem_delta_bytes = mem_after_bytes.saturating_sub(mem_before_bytes);

    latencies_micros.sort_unstable();
    let min_ms = latencies_micros[0] as f64 / 1000.0;
    let p50_ms = latencies_micros[latencies_micros.len() / 2] as f64 / 1000.0;
    let p95_ms = latencies_micros[(latencies_micros.len() * 95) / 100] as f64 / 1000.0;
    let max_ms = *latencies_micros.last().unwrap_or(&0) as f64 / 1000.0;
    let mean_ms =
        (latencies_micros.iter().sum::<u128>() as f64 / latencies_micros.len() as f64) / 1000.0;

    println!(
        "\n=== Second Brain 1,000-Note Benchmark ===\n\
         Indexed notes       : {}\n\
         Full index build    : {:.2} ms\n\
         No-op sync          : {:.2} ms\n\
         SQLite index size   : {:.2} MiB ({} bytes)\n\
         Process RSS before  : {:.2} MiB\n\
         Process RSS after   : {:.2} MiB (delta +{:.2} MiB)\n\
         Search latency (100 queries): min={:.3} ms, p50={:.3} ms, mean={:.3} ms, p95={:.3} ms, max={:.3} ms\n\
         =========================================",
        stats.indexed_notes,
        build_elapsed.as_secs_f64() * 1000.0,
        noop_sync_elapsed.as_secs_f64() * 1000.0,
        stats.index_size_bytes as f64 / (1024.0 * 1024.0),
        stats.index_size_bytes,
        mem_before_bytes as f64 / (1024.0 * 1024.0),
        mem_after_bytes as f64 / (1024.0 * 1024.0),
        mem_delta_bytes as f64 / (1024.0 * 1024.0),
        min_ms,
        p50_ms,
        mean_ms,
        p95_ms,
        max_ms,
    );

    assert!(
        p95_ms < 250.0,
        "p95 search latency unexpectedly slow: {p95_ms:.2} ms"
    );
}

#[test]
fn ui_helper_methods_and_token_persistence() {
    let (notes_root, cache_root, brain) = make_test_brain();

    let project_info = brain
        .ensure_project("zephyr", Some("Zephyr UI"))
        .expect("ensure_project");
    assert_eq!(project_info.slug, "zephyr");
    assert_eq!(project_info.note_count, 1);

    let abs_path = brain
        .resolve_absolute_path("projects/zephyr/project.md")
        .expect("resolve_absolute_path");
    assert!(abs_path.is_file());
    assert!(abs_path.starts_with(dunce::canonicalize(brain.notes_dir()).expect("canon")));

    let shared_journal = brain.today_journal_path(None).expect("shared journal path");
    assert!(shared_journal.starts_with("shared/journal/"));
    assert!(shared_journal.ends_with(".md"));

    let project_journal = brain
        .today_journal_path(Some("zephyr"))
        .expect("project journal path");
    assert!(project_journal.starts_with("projects/zephyr/journal/"));

    // Token persistence via AuthToken::load_or_create
    let token_path = cache_root.path().join("second_brain.token");
    let created_token = AuthToken::load_or_create(&token_path).expect("create token");
    let reloaded_token = AuthToken::load_or_create(&token_path).expect("reload token");
    assert!(reloaded_token.verify(created_token.expose()));

    // Active workspace propagation to MCP server when cwd is omitted
    write_projects_yaml(
        notes_root.path(),
        "projects:\n  zephyr:\n    name: Zephyr UI\n    remotes:\n      - github.com/acme/zephyr\n",
    );
    let repo_dir = TempDir::new().expect("create zephyr repo");
    fs::create_dir_all(repo_dir.path().join(".git")).expect("create .git");
    fs::write(
        repo_dir.path().join(".git").join("config"),
        "[remote \"origin\"]\n\turl = git@github.com:acme/zephyr.git\n",
    )
    .expect("write git config");
    brain.set_active_workspace(Some(repo_dir.path().to_path_buf()));

    let server = start_mcp_server(brain, McpServerConfig::loopback(0, reloaded_token.clone()))
        .expect("start mcp");
    let auth_header = format!("Bearer {}", reloaded_token.expose());
    let reply = send_http_request(
        server.port(),
        "POST",
        "/mcp",
        &[
            ("Authorization", &auth_header),
            ("Content-Type", "application/json"),
        ],
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": {
                "name": "list_notes",
                "arguments": { "scope": "current" }
            }
        })
        .to_string(),
    );
    assert_eq!(reply.status, 200);
    let parsed: Value = serde_json::from_str(&reply.body).expect("parse list_notes");
    assert_eq!(
        parsed["result"]["structuredContent"]["active_project"],
        "zephyr"
    );
    server.shutdown();
}

#[test]
fn create_note_generates_unique_filenames_and_blocks_secrets() {
    let (_notes_root, _cache_root, brain) = make_test_brain();

    assert_eq!(
        slugify_title("Café & Architectuur: v2!"),
        "cafe-architectuur-v2"
    );
    assert_eq!(slugify_title("CON"), "note-con");
    assert_eq!(slugify_title("!!!"), "untitled");

    let first = brain
        .create_note(CreateNoteRequest {
            title: "Sprint Evaluatie".to_string(),
            project: Some("alpha".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["planning".to_string()],
            content: "Eerste sprint notitie.".to_string(),
            updated_by: Some("ui".to_string()),
        })
        .expect("create first note");
    assert_eq!(first.path, "projects/alpha/notes/sprint-evaluatie.md");

    let second = brain
        .create_note(CreateNoteRequest {
            title: "Sprint Evaluatie".to_string(),
            project: Some("alpha".to_string()),
            folder: Some("notes".to_string()),
            tags: vec!["planning".to_string()],
            content: "Tweede sprint notitie.".to_string(),
            updated_by: Some("ui".to_string()),
        })
        .expect("create second note with same title");
    assert_eq!(second.path, "projects/alpha/notes/sprint-evaluatie-2.md");

    // 8 concurrent creates with the exact same title must all get unique paths with zero lost text
    let barrier = Arc::new(Barrier::new(8));
    let mut handles = Vec::new();
    for index in 0..8 {
        let brain = brain.clone();
        let barrier = barrier.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            brain
                .create_note(CreateNoteRequest {
                    title: "Ideeën Overzicht".to_string(),
                    project: None,
                    folder: Some("inbox".to_string()),
                    tags: vec!["idee".to_string()],
                    content: format!("Unieke tekst van maker {index:02}."),
                    updated_by: Some(format!("user-{index}")),
                })
                .expect("concurrent create_note")
        }));
    }

    let mut created_paths = std::collections::HashSet::new();
    for handle in handles {
        let result = handle.join().expect("join create worker");
        assert!(result.path.starts_with("shared/inbox/ideeen-overzicht"));
        assert!(created_paths.insert(result.path));
    }
    assert_eq!(created_paths.len(), 8);

    // Every concurrently created note must be searchable in FTS5 immediately
    let hits = brain
        .search_notes(SearchNotesQuery {
            query: "Unieke tekst van maker".to_string(),
            scope: Some(ProjectScope::Shared),
            folder: Some("inbox".to_string()),
            limit: Some(20),
            ..Default::default()
        })
        .expect("search created notes");
    assert_eq!(hits.len(), 8);

    // Secret scanner still blocks create_note before creating a file
    let fake_key = ["ghp_", "create1234567890abcdefghijklmnopqr"].concat();
    let secret_err = brain
        .create_note(CreateNoteRequest {
            title: "Geheim Test".to_string(),
            project: None,
            folder: None,
            tags: vec![],
            content: format!("Sleutel: {fake_key}"),
            updated_by: None,
        })
        .expect_err("create_note must block secret");
    assert!(matches!(
        secret_err,
        SecondBrainError::SecretDetected { .. }
    ));
    assert!(!secret_err.to_string().contains(&fake_key));
    assert!(
        brain
            .read_note("shared/notes/geheim-test.md", None)
            .is_err()
    );
}

#[test]
fn move_note_preserves_text_handles_collisions_and_updates_index() {
    let (_notes_root, _cache_root, brain) = make_test_brain();

    // Create source note in project alpha with custom extra frontmatter
    let source_abs = brain
        .notes_dir()
        .join("projects")
        .join("alpha")
        .join("notes")
        .join("roadmap.md");
    fs::create_dir_all(source_abs.parent().expect("parent")).expect("create alpha/notes");
    fs::write(
        &source_abs,
        "---\ntitle: Kwartaal Roadmap\nproject: alpha\ntags:\n  - roadmap\ncustom_priority: high\n---\n\nUnieke roadmap inhoud: kwartaal_doel_88.\n",
    )
    .expect("write source note");
    brain.sync_index().expect("sync initial index");

    // Pre-existing note with the same filename in target project beta to verify collision safety
    brain
        .write_note(WriteNoteRequest {
            path: "projects/beta/notes/roadmap.md".to_string(),
            title: "Bestaande Beta Roadmap".to_string(),
            tags: vec!["beta".to_string()],
            content: "Bestaande beta tekst mag nooit overschreven worden.".to_string(),
            project: Some("beta".to_string()),
            expected_revision: None,
            updated_by: Some("tester".to_string()),
            active_project: Some("beta".to_string()),
        })
        .expect("write existing beta note");

    // Move alpha/notes/roadmap.md -> beta (collision -> roadmap-2.md)
    let moved = brain
        .move_note(MoveNoteRequest {
            source_path: "projects/alpha/notes/roadmap.md".to_string(),
            target_project: Some("beta".to_string()),
            target_folder: None,
            updated_by: Some("ui-user".to_string()),
        })
        .expect("move note alpha -> beta");

    assert_eq!(moved.source_path, "projects/alpha/notes/roadmap.md");
    assert_eq!(moved.destination_path, "projects/beta/notes/roadmap-2.md");
    assert_eq!(moved.target_project.as_deref(), Some("beta"));

    // Source file is gone, existing beta file is untouched, moved note has updated project & preserved text
    assert!(
        brain
            .read_note("projects/alpha/notes/roadmap.md", None)
            .is_err()
    );
    let untouched_beta = brain
        .read_note("projects/beta/notes/roadmap.md", None)
        .expect("existing beta note intact");
    assert!(
        untouched_beta
            .content
            .contains("mag nooit overschreven worden")
    );

    let moved_doc = brain
        .read_note("projects/beta/notes/roadmap-2.md", None)
        .expect("read moved note");
    assert_eq!(moved_doc.project.as_deref(), Some("beta"));
    assert_eq!(moved_doc.title, "Kwartaal Roadmap");
    assert_eq!(moved_doc.tags, vec!["roadmap"]);
    assert!(moved_doc.content.contains("kwartaal_doel_88"));
    let moved_raw = fs::read_to_string(
        brain
            .resolve_absolute_path("projects/beta/notes/roadmap-2.md")
            .expect("resolve moved path"),
    )
    .expect("read raw moved file");
    assert!(moved_raw.contains("custom_priority: high"));

    // FTS5 index updated: alpha has 0 hits, beta finds the moved note
    let alpha_hits = brain
        .search_notes(SearchNotesQuery {
            query: "kwartaal_doel_88".to_string(),
            scope: Some(ProjectScope::Project("alpha".to_string())),
            ..Default::default()
        })
        .expect("search alpha after move");
    assert!(alpha_hits.is_empty());

    let beta_hits = brain
        .search_notes(SearchNotesQuery {
            query: "kwartaal_doel_88".to_string(),
            scope: Some(ProjectScope::Project("beta".to_string())),
            ..Default::default()
        })
        .expect("search beta after move");
    assert_eq!(beta_hits.len(), 1);
    assert_eq!(beta_hits[0].path, "projects/beta/notes/roadmap-2.md");

    // Move beta -> shared with explicit target_folder
    let moved_shared = brain
        .move_note(MoveNoteRequest {
            source_path: "projects/beta/notes/roadmap-2.md".to_string(),
            target_project: None,
            target_folder: Some("memory".to_string()),
            updated_by: Some("ui-user".to_string()),
        })
        .expect("move note beta -> shared");
    assert_eq!(moved_shared.destination_path, "shared/memory/roadmap-2.md");
    assert_eq!(moved_shared.target_project, None);

    let shared_doc = brain
        .read_note("shared/memory/roadmap-2.md", None)
        .expect("read moved shared note");
    assert_eq!(shared_doc.project, None);
    assert!(shared_doc.content.contains("kwartaal_doel_88"));

    let shared_hits = brain
        .search_notes(SearchNotesQuery {
            query: "kwartaal_doel_88".to_string(),
            scope: Some(ProjectScope::Shared),
            ..Default::default()
        })
        .expect("search shared after move");
    assert_eq!(shared_hits.len(), 1);
    assert_eq!(shared_hits[0].path, "shared/memory/roadmap-2.md");

    // Reject moving paths outside `notes/`
    assert!(
        brain
            .move_note(MoveNoteRequest {
                source_path: "../_meta/projects.yaml".to_string(),
                target_project: None,
                target_folder: None,
                updated_by: None,
            })
            .is_err()
    );
}
