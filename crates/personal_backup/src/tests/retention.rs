use super::*;

#[test]
fn schedule_catches_up_and_retains_hourly_daily_weekly_and_safety_points() {
    assert!(is_due(None, 0));
    assert!(!is_due(Some(10), 3609));
    assert!(is_due(Some(10), 3610));
    assert!(is_due(Some(10), 10_000));
    let points = (0..24 * 50)
        .rev()
        .map(|hour| BackupPoint {
            path: PathBuf::from(hour.to_string()),
            created_at: hour * 3600,
            verified_at: hour * 3600,
            bytes: 42,
            files: 1,
            reason: if hour == 0 {
                BackupReason::BeforeSwitch
            } else {
                BackupReason::Hourly
            },
        })
        .collect::<Vec<_>>();
    let removed = expired(&points);
    assert_eq!(points.len() - removed.len(), 24 + 7 + 4 + 1);
    assert!(
        removed
            .iter()
            .all(|point| point.reason == BackupReason::Hourly && point.created_at < 49 * 24 * 3600)
    );
}

#[test]
fn catches_up_only_if_changed_and_replaces_damaged_payloads() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let first = plan.run_if_due(&code)?.context("first point")?;
    assert!(plan.run_at(&code, first.created_at + 7200)?.is_none());
    fs::write(area.path().join("project/changed.txt"), "another revision")?;
    assert!(plan.run_at(&code, first.created_at + 3599)?.is_none());
    let latest = plan
        .run_at(&code, first.created_at + 3600)?
        .context("changed point")?;
    let mut damaged = File::options().read(true).write(true).open(&latest.path)?;
    let mut value = [0];
    damaged.seek(SeekFrom::End(-25))?;
    damaged.read_exact(&mut value)?;
    damaged.seek(SeekFrom::Current(-1))?;
    damaged.write_all(&[value[0] ^ 1])?;
    drop(damaged);
    let checked = plan.checked_index(&code)?;
    assert_eq!(checked.unreadable.len(), 1);
    assert_eq!(checked.points, vec![first]);
    let replacement = plan
        .run_at(&code, latest.created_at + 7200)?
        .context("replacement")?;
    assert_eq!(verify(&replacement.path, &code)?, plan.inventory()?);
    Ok(())
}

#[test]
fn control_state_and_credentials_are_never_staged_as_project_data() -> Result<()> {
    let (area, plan, code) = fixture()?;
    let project = area.path().join("project");
    for name in [
        "control.sqlite",
        "connections.sqlite",
        "host.lock",
        "second_brain.token",
        "development_credentials",
    ] {
        fs::write(project.join(name), "excluded test data")?;
    }
    fs::write(project.join("commands.rs"), "project source")?;
    let current = plan.inventory()?;
    assert_eq!(current.files.len(), 2);
    assert_eq!(current.excluded.len(), 5);
    let disguised = sqlite(&project.join("renamed.db"))?;
    disguised.exec("CREATE TABLE server(identity BLOB); CREATE TABLE devices(id TEXT); CREATE TABLE commands(id BLOB)")?()?;
    assert!(plan.create(&code, BackupReason::Manual).is_err());
    assert!(plan.index(&code)?.points.is_empty());
    Ok(())
}

#[test]
fn explicitly_selected_linked_worktree_becomes_a_standalone_checkout() -> Result<()> {
    let (area, mut plan, code) = fixture()?;
    let root = area.path().join("project");
    let common = area.path().join("primary/.git");
    let private = common.join("worktrees/feature");
    fs::create_dir_all(&private)?;
    fs::create_dir_all(common.join("objects/pack"))?;
    fs::create_dir_all(common.join("refs/heads"))?;
    fs::write(common.join("objects/pack/history.pack"), "shared history")?;
    fs::write(common.join("HEAD"), "ref: refs/heads/main")?;
    fs::write(common.join("index"), "primary staging area")?;
    fs::write(private.join("HEAD"), "ref: refs/heads/feature")?;
    fs::write(private.join("index"), "feature staging area")?;
    fs::write(private.join("commondir"), "../..\n")?;
    fs::write(
        private.join("gitdir"),
        root.join(".git").to_string_lossy().as_bytes(),
    )?;
    fs::write(
        root.join(".git"),
        format!("gitdir: {}\n", private.display()),
    )?;
    plan.sources = vec![Source::LinkedProject {
        id: "feature".into(),
        root,
        common_git_dir: common,
    }];
    let point = plan.create(&code, BackupReason::BeforeSwitch)?;
    let staged = stage_restore(&point.path, &code, &area.path().join("checkout"))?;
    let git = staged
        .directory
        .join(
            staged
                .inventory
                .projects
                .get("feature")
                .context("missing linked worktree")?,
        )
        .join(".git");
    assert_eq!(
        fs::read_to_string(git.join("HEAD"))?,
        "ref: refs/heads/feature"
    );
    assert_eq!(
        fs::read_to_string(git.join("index"))?,
        "feature staging area"
    );
    assert_eq!(
        fs::read_to_string(git.join("objects/pack/history.pack"))?,
        "shared history"
    );
    assert!(git.join("refs/heads").is_dir());
    for name in ["commondir", "gitdir", "worktrees"] {
        assert!(!git.join(name).exists());
    }
    fs::write(private.join("gitdir"), "unrelated")?;
    assert!(plan.inventory().is_err());
    Ok(())
}

#[test]
fn retention_only_removes_expired_archives_owned_by_the_plan() -> Result<()> {
    let (_area, plan, code) = fixture()?;
    let manual = plan.create(&code, BackupReason::Manual)?;
    let safety = plan.create(&code, BackupReason::BeforeMigration)?;
    let renamed = plan.destination.join("saved-by-user.zedbackup");
    snapshot::capture(&plan, |snapshot| {
        for hour in 0..48u64 {
            let manifest = Manifest {
                id: uuid::Uuid::new_v4(),
                created_at: hour * 3600,
                reason: BackupReason::Hourly,
                inventory: snapshot.inventory.clone(),
            };
            let point = archive::publish(&plan.destination, &code, &manifest, snapshot)?;
            if hour == 0 {
                fs::copy(&point.path, &renamed)?;
            }
        }
        Ok(())
    })?;
    plan.prune(&code, &safety)?;
    let index = plan.checked_index(&code)?;
    assert!(index.unreadable.is_empty());
    assert_eq!(
        index
            .points
            .iter()
            .filter(|point| point.reason == BackupReason::Hourly)
            .count(),
        24 + 1 + 1 + 1
    );
    assert!(index.points.contains(&manual));
    assert!(index.points.contains(&safety));
    assert!(renamed.is_file());
    Ok(())
}

#[test]
fn changing_wal_retries_the_entire_snapshot() -> Result<()> {
    let (area, plan, _code) = fixture()?;
    let database = sqlite(&area.path().join("project/data.db"))?;
    database.exec("PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0")?()?;
    database.exec("CREATE TABLE state (count INTEGER)")?()?;
    database.exec("INSERT INTO state VALUES (1)")?()?;
    let mut attempts = 0;
    snapshot::capture(&plan, |snapshot| {
        attempts += 1;
        if attempts == 1 {
            database.exec("UPDATE state SET count = 2")?()?;
        }
        snapshot.validate()
    })?;
    assert_eq!(attempts, 2);
    Ok(())
}
