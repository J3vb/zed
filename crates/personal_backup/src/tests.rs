use super::*;
use sqlez::connection::Connection;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use tempfile::{TempDir, tempdir};

pub(super) fn fixture() -> Result<(TempDir, BackupPlan, RecoveryCode)> {
    let area = tempdir()?;
    let destination = area.path().join("backup");
    let project = area.path().join("project");
    fs::create_dir(&destination)?;
    fs::create_dir(&project)?;
    fs::write(project.join("changed.txt"), "uncommitted data")?;
    let mut plan = BackupPlan::new(destination);
    plan.sources
        .push(Source::project("opaque:/../project", project));
    Ok((area, plan, RecoveryCode::generate()?))
}

#[test]
fn second_destination_gets_the_identical_recovery_point_after_an_outage() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let secondary = area.path().join("second");
    let point = plan.create(&code, BackupReason::Manual)?;
    assert!(plan.replicate(&point, &code, &secondary).is_err());
    assert!(plan.replicate(&point, &code, &plan.destination).is_err());
    assert!(
        plan.replicate(&point, &code, &area.path().join("project"))
            .is_err()
    );
    fs::write(area.path().join("project/changed.txt"), "later edit")?;
    fs::create_dir(&secondary)?;
    plan.replicate(&point, &code, &secondary)?;
    plan.replicate(&point, &code, &secondary)?;
    let copy = secondary.join(point.path.file_name().context("archive file")?);
    assert_eq!(fs::read(&point.path)?, fs::read(&copy)?);
    let restored = area.path().join("staging");
    let staged = stage_restore(&copy, &code, &restored)?;
    let project = staged
        .inventory
        .projects
        .values()
        .next()
        .context("restored project")?;
    assert_eq!(
        fs::read_to_string(restored.join(project).join("changed.txt"))?,
        "uncommitted data"
    );
    let next = plan.create(&code, BackupReason::Manual)?;
    let occupied = secondary.join(next.path.file_name().context("next file")?);
    fs::write(&occupied, "pre-existing")?;
    assert!(plan.replicate(&next, &code, &secondary).is_err());
    assert_eq!(fs::read_to_string(occupied)?, "pre-existing");
    assert_eq!(verify(&point.path, &code)?, verify(&copy, &code)?);
    Ok(())
}

fn sqlite(path: &Path) -> Result<Connection> {
    Connection::try_open_file(path.to_str().context("test path")?)
}

#[test]
fn replacing_a_valid_archive_after_preview_requires_another_review() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let first = plan.create(&code, BackupReason::Manual)?;
    let reviewed = verify(&first.path, &code)?;
    fs::write(area.path().join("project/changed.txt"), "different")?;
    let second = plan.create(&code, BackupReason::Manual)?;
    let path = area.path().join("selected.zedbackup");
    fs::copy(&second.path, &path)?;
    let target = area.path().join("review");
    assert!(stage_reviewed_restore(&path, &code, &target, &reviewed).is_err());
    assert!(!target.exists());
    fs::copy(&first.path, &path)?;
    let staged = stage_reviewed_restore(&path, &code, &target, &reviewed)?;
    assert_eq!(staged.inventory, reviewed);
    Ok(())
}

#[test]
fn encrypted_recovery_on_a_clean_machine() -> Result<()> {
    let (area, mut plan, code) = fixture()?;
    let project = area.path().join("project");
    fs::create_dir_all(project.join(".git/objects/pack"))?;
    fs::write(
        project.join(".git/objects/pack/history.pack"),
        vec![13; 600_000],
    )?;
    fs::write(project.join(".git/HEAD"), "ref: refs/heads/main")?;
    fs::write(project.join("new.txt"), "new untracked file")?;
    fs::write(project.join("empty.txt"), "")?;
    let brain = area.path().join("brain");
    fs::create_dir_all(brain.join("notes/shared"))?;
    fs::write(brain.join("notes/shared/edit.md"), "edited note")?;
    let log = area.path().join("agent_writes_old.json");
    fs::write(&log, r#"[{"status":"saved"}]"#)?;
    plan.sources.push(Source::SecondBrain {
        root: brain,
        agent_writes: Some(log),
    });
    let draft = area.path().join("confirmed.json");
    fs::write(&draft, "acknowledged draft")?;
    plan.sources.push(Source::Drafts(draft));

    let point = plan.create(&code, BackupReason::BeforeSwitch)?;
    let bytes = fs::read(&point.path)?;
    for marker in [
        "uncommitted data",
        "changed.txt",
        "opaque:/../project",
        "edited note",
        &code.expose(),
    ] {
        assert!(
            !bytes
                .windows(marker.len())
                .any(|window| window == marker.as_bytes())
        );
    }
    let external = tempdir()?;
    let archive = external.path().join("moved.zedbackup");
    fs::copy(&point.path, &archive)?;
    let recovered = RecoveryCode::parse(&code.expose())?;
    let staged = stage_restore(&archive, &recovered, &external.path().join("review"))?;
    let root = staged.directory.join(
        staged
            .inventory
            .projects
            .get("opaque:/../project")
            .context("project")?,
    );
    assert_eq!(
        fs::read(root.join(".git/objects/pack/history.pack"))?,
        vec![13; 600_000]
    );
    assert_eq!(
        fs::read_to_string(root.join("changed.txt"))?,
        "uncommitted data"
    );
    assert_eq!(
        fs::read_to_string(root.join("new.txt"))?,
        "new untracked file"
    );
    assert_eq!(fs::metadata(root.join("empty.txt"))?.len(), 0);
    assert_eq!(
        fs::read_to_string(staged.directory.join("drafts/confirmed.json"))?,
        "acknowledged draft"
    );
    let notes = staged.notes_root.as_ref().context("missing notes")?;
    assert_eq!(
        fs::read_to_string(notes.join("notes/shared/edit.md"))?,
        "edited note"
    );
    let associated = staged
        .agent_writes_for(&external.path().join("state"), notes)?
        .context("missing agent log")?;
    assert!(!associated.exists());
    assert_eq!(
        staged.agent_writes_for(&staged.directory.join("state"), notes)?,
        staged.agent_writes
    );
    assert_eq!(
        fs::read_to_string(staged.agent_writes.context("missing agent log")?)?,
        r#"[{"status":"saved"}]"#
    );
    assert_eq!(plan.index(&code)?.points, vec![point]);
    Ok(())
}

#[test]
fn wal_snapshots_preserve_sqlite_versions_and_drafts_without_grants() -> Result<()> {
    let (area, mut plan, code) = fixture()?;
    let threads = area.path().join("threads.db");
    let active = sqlite(&threads)?;
    active.exec(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; PRAGMA user_version = 12",
    )?()?;
    active.exec(
        "CREATE TABLE threads(id TEXT PRIMARY KEY, data_type TEXT NOT NULL, data BLOB NOT NULL)",
    )?()?;
    let json = br#"{"messages":[],"draft_prompt":["confirmed"],"sandbox_grants":{"allow_fs_write_all":true},"sandboxed_terminal_temp_dir":"obsolete"}"#;
    let mut insert =
        active.exec_bound::<(&str, &str, Vec<u8>)>("INSERT INTO threads VALUES(?, ?, ?)")?;
    insert(("thread/1", "json", json.to_vec()))?;
    insert(("thread/2", "zstd", zstd::encode_all(json.as_slice(), 3)?))?;
    active.exec("BEGIN IMMEDIATE")?()?;
    insert(("pending", "json", json.to_vec()))?;
    plan.sources.push(Source::Threads(threads));
    let workspaces = area.path().join("db.sqlite");
    let workspace = sqlite(&workspaces)?;
    workspace.exec("CREATE TABLE workspaces(paths TEXT, session_id TEXT); CREATE TABLE trusted_worktrees(path TEXT); CREATE TABLE command_registry(id TEXT)")?()?;
    workspace.exec("INSERT INTO workspaces VALUES('shared', 'open session'); INSERT INTO trusted_worktrees VALUES('old trust'); INSERT INTO command_registry VALUES('pending command')")?()?;
    plan.sources.push(Source::Workspaces(workspaces));

    let point = plan.create(&code, BackupReason::BeforeMigration)?;
    let staged = stage_restore(&point.path, &code, &area.path().join("restored"))?;
    assert_eq!(staged.inventory.threads.len(), 2);
    assert_eq!(staged.inventory.drafts.len(), 2);
    assert!(!staged.inventory.threads.contains_key("pending"));
    assert_eq!(staged.inventory, plan.inventory()?);
    let restored_path = staged.directory.join("threads/threads.db");
    let restored = sqlite(&restored_path)?;
    assert_eq!(
        restored.select_row::<i64>("PRAGMA user_version")?()?,
        Some(12)
    );
    let rows = restored.select::<(String, Vec<u8>)>("SELECT data_type, data FROM threads")?()?;
    assert_eq!(rows.len(), 2);
    for (encoding, bytes) in rows {
        let json = if encoding == "zstd" {
            zstd::decode_all(bytes.as_slice())?
        } else {
            bytes
        };
        assert_eq!(
            serde_json::from_slice::<serde_json::Value>(&json)?,
            serde_json::json!({"messages":[], "draft_prompt":["confirmed"]})
        );
    }
    assert_eq!(
        active.select_row::<Vec<u8>>("SELECT data FROM threads WHERE id='thread/1'")?()?,
        Some(json.to_vec())
    );
    active.exec("ROLLBACK")?()?;
    let review = sqlite(&staged.directory.join("workspaces/db.sqlite"))?;
    assert_eq!(
        review.select_row::<String>("SELECT paths FROM workspaces WHERE session_id IS NULL")?()?,
        Some("shared".into())
    );
    assert_eq!(
        review.select_row::<i64>("SELECT count(*) FROM trusted_worktrees")?()?,
        Some(0)
    );
    assert_eq!(
        review.select_row::<i64>("SELECT count(*) FROM command_registry")?()?,
        Some(0)
    );
    assert_eq!(
        workspace.select_row::<i64>("SELECT count(*) FROM trusted_worktrees")?()?,
        Some(1)
    );
    insert(("later", "json", json.to_vec()))?;
    active.exec("UPDATE threads SET data = x'7B7D' WHERE id = 'thread/1'")?()?;
    let differences = staged.inventory.differences(&plan.inventory()?);
    assert_eq!(
        differences.threads.get("later"),
        Some(&Difference::OnlyThere)
    );
    assert_eq!(
        differences.threads.get("thread/1"),
        Some(&Difference::Conflict)
    );
    assert!(!differences.threads.contains_key("thread/2"));
    Ok(())
}

#[test]
fn excludes_access_state_models_and_caches_and_reports_conflicts() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let project = area.path().join("project");
    for relative in [
        "target",
        ".cache",
        "node_modules",
        "sessions",
        "personal_network",
        ".ssh",
    ] {
        fs::create_dir(project.join(relative))?;
        fs::write(project.join(relative).join("private"), "ignored")?;
    }
    for file in [
        "model.gguf",
        "model.safetensors",
        "blocklist.json",
        "command_registry.json",
        "second_brain.token",
        "development_credentials",
        "credentials",
        "approvals.json",
    ] {
        fs::write(project.join(file), "ignored")?;
    }
    let inventory = plan.inventory()?;
    assert_eq!(inventory.files.len(), 1);
    assert_eq!(inventory.excluded.len(), 14);
    let point = plan.create(&code, BackupReason::BeforeRestore)?;
    fs::write(project.join("changed.txt"), "a live edit")?;
    fs::write(project.join("new.txt"), "new")?;
    fs::write(project.join("blocklist.json"), "newly blocked")?;
    let staged = stage_restore(&point.path, &code, &area.path().join("review"))?;
    let live = plan.inventory()?;
    let diff = staged.inventory.differences(&live);
    assert_eq!(diff.files.len(), 2);
    assert!(
        diff.files
            .values()
            .any(|change| *change == Difference::OnlyThere)
    );
    assert!(
        diff.files
            .values()
            .any(|change| *change == Difference::Conflict)
    );
    assert!(
        live.differences(&inventory)
            .files
            .values()
            .any(|change| *change == Difference::OnlyHere)
    );
    assert_eq!(
        fs::read_to_string(project.join("blocklist.json"))?,
        "newly blocked"
    );
    assert_eq!(
        fs::read_to_string(project.join("changed.txt"))?,
        "a live edit"
    );
    Ok(())
}

#[test]
fn rejects_bad_codes_truncation_tampering_and_existing_restore_targets() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let point = plan.create(&code, BackupReason::Manual)?;
    let destination = area.path().join("project");
    assert!(stage_restore(&point.path, &code, &destination).is_err());
    let empty = area.path().join("existing");
    fs::create_dir(&empty)?;
    assert!(stage_restore(&point.path, &code, &empty).is_err());
    assert!(empty.is_dir());
    let restore = area.path().join("staging");
    assert!(stage_restore(&point.path, &RecoveryCode::generate()?, &restore).is_err());
    let mut mistyped = code.expose();
    let last = mistyped.pop().context("missing checksum")?;
    mistyped.push(if last == '1' { '2' } else { '1' });
    assert!(RecoveryCode::parse(&mistyped).is_err());
    assert!(!restore.exists());
    let mut damaged = File::options().read(true).write(true).open(&point.path)?;
    let mut value = [0];
    damaged.seek(SeekFrom::End(-25))?;
    damaged.read_exact(&mut value)?;
    damaged.seek(SeekFrom::Current(-1))?;
    damaged.write_all(&[value[0] ^ 1])?;
    assert!(verify(&point.path, &code).is_err());
    assert!(stage_restore(&point.path, &code, &restore).is_err());
    assert!(!restore.exists());
    damaged.set_len(point.bytes - 2)?;
    assert!(verify(&point.path, &code).is_err());
    assert_eq!(plan.index(&code)?.unreadable.len(), 1);
    assert_eq!(
        fs::read_to_string(destination.join("changed.txt"))?,
        "uncommitted data"
    );
    Ok(())
}

#[test]
fn unsafe_paths_and_linked_checkouts_fail_closed() -> Result<()> {
    for name in [
        "../payload",
        "/absolute",
        "a/../../b",
        "c:/data",
        "\\\\server\\share",
        "a//b",
        "NUL.txt",
        "a/trailing.",
        "b/COM1",
        "a/.",
        "a\\b",
        "file:stream",
        "a/.. ",
    ] {
        assert!(snapshot::check_name(name).is_err(), "{name}");
    }
    let (area, mut plan, code) = fixture()?;
    let project = area.path().join("project");
    plan.destination = project.clone();
    assert!(plan.create(&code, BackupReason::Manual).is_err());
    assert!(!project.join(".zed-backup.lock").exists());
    plan.destination = area.path().join("backup");
    fs::write(project.join(".git"), "gitdir: ../external")?;
    assert!(plan.create(&code, BackupReason::Manual).is_err());
    assert!(plan.index(&code)?.points.is_empty());
    Ok(())
}

#[test]
fn retry_on_change_and_leave_good_backup_on_failure() -> Result<()> {
    let (area, mut plan, code) = fixture()?;
    let live = area.path().join("project/changed.txt");
    let mut attempts = 0;
    snapshot::capture(&plan, |snapshot| {
        attempts += 1;
        if attempts == 1 {
            fs::write(&live, "changed while reading")?;
        }
        snapshot.validate()
    })?;
    assert_eq!(attempts, 2);
    let point = plan.run_if_due(&code)?.context("missing initial backup")?;
    assert!(plan.run_if_due(&code)?.is_none());
    let saved = fs::read(&point.path)?;
    let detached = area.path().join("unavailable");
    let original = std::mem::replace(&mut plan.destination, detached);
    assert!(plan.run_if_due(&code).is_err());
    assert!(!plan.destination.exists());
    plan.destination = original;
    let lock = plan.lock()?;
    assert!(plan.create(&code, BackupReason::BeforeMigration).is_err());
    drop(lock);
    let mut attempts = 0;
    let result = snapshot::capture(&plan, |snapshot| {
        attempts += 1;
        File::options().append(true).open(&live)?.write_all(b"!")?;
        snapshot.validate()
    });
    assert!(result.is_err());
    assert_eq!(attempts, 3);
    let missing = area.path().join("missing.db");
    plan.sources.push(Source::Threads(missing.clone()));
    assert!(plan.create(&code, BackupReason::Manual).is_err());
    assert!(!missing.exists());
    assert_eq!(plan.index(&code)?.points.len(), 1);
    assert_eq!(fs::read(&point.path)?, saved);
    verify(&point.path, &code)?;
    plan.sources.pop();
    plan.create(&code, BackupReason::BeforeMigration)?;
    assert_eq!(plan.index(&code)?.points.len(), 2);
    Ok(())
}

mod retention;
