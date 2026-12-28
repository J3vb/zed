use super::*;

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
