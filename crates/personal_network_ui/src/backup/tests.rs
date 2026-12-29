use super::*;
use crate::{Mode, install};
use agent_ui::test_support::init_test;
use gpui::TestAppContext;
use tempfile::tempdir;

#[gpui::test]
async fn recurring_backups_follow_the_laptop_mode_not_the_listener(cx: &mut TestAppContext) {
    init_test(cx);
    let directory = tempdir().expect("isolated preferences");
    let controller = cx.update(|cx| {
        install(directory.path().to_owned(), cx);
        Controller::global(cx)
    });
    controller.update(cx, |state, cx| {
        state.preferences.mode = Mode::Server;
        state.save(cx);
        assert!(state.backups.timer.is_none());
        state.preferences.backup = directory.path().join("test-only");
        state.save(cx);
        assert!(state.hosting.is_none());
        assert!(state.backups.timer.is_some());
        assert!(state.backups.due(Instant::now()));
        let now = personal_network::timestamp();
        state.backups.verified((
            BackupPoint {
                path: directory.path().join("old.zedbackup"),
                created_at: now.saturating_sub(7200),
                verified_at: now,
                bytes: 42,
                reason: BackupReason::Hourly,
                files: 1,
            },
            42,
        ));
        assert!(!state.backups.due(Instant::now() + Duration::from_secs(300)));
        assert!(
            state
                .backups
                .due(Instant::now() + Duration::from_secs(3601))
        );
        state.preferences.pause_hourly_backups = true;
        state.save(cx);
        assert!(state.backups.timer.is_none());
        state.preferences.pause_hourly_backups = false;
        state.preferences.mode = Mode::Client;
        state.save(cx);
        assert!(state.backups.timer.is_none());
    });
}

#[test]
fn two_computers_can_compare_and_stage_the_same_project_under_different_roots() -> Result<()> {
    use super::restore::restore_or_preview;
    use std::fs;
    let directory = tempdir()?;
    let laptop = directory.path().join("laptop/repository");
    let desktop = directory.path().join("desktop/work");
    let backups = directory.path().join("copies");
    for folder in [&laptop, &desktop, &backups] {
        fs::create_dir_all(folder)?;
        fs::write(folder.join("same.txt"), "unchanged")?;
    }
    fs::write(laptop.join("shared.txt"), "laptop edit")?;
    fs::write(desktop.join("shared.txt"), "desktop edit")?;
    fs::write(laptop.join("only-laptop.txt"), "new")?;
    fs::write(desktop.join("only-desktop.txt"), "new")?;

    let mut preferences = Preferences::default();
    preferences
        .comparison_names
        .insert(desktop.clone(), "repository".into());
    let plans = |root: PathBuf| -> Result<_> {
        let mut plan = BackupPlan::new(backups.clone());
        plan.sources = project_sources(&preferences, BTreeSet::from([root]))?;
        Ok(plan)
    };
    let code = RecoveryCode::generate()?;
    let point = plans(desktop.clone())?.create(&code, BackupReason::Manual)?;
    let (preview, review) = restore_or_preview(
        point.path.clone(),
        RecoveryCode::parse(&code.expose())?,
        None,
        None,
        Some(plans(laptop.clone())),
    )?;
    assert!(
        preview
            .iter()
            .any(|line| line == "Different contents · repository/shared.txt")
    );
    assert!(
        preview
            .iter()
            .any(|line| line == "Only on this computer · repository/only-laptop.txt")
    );
    assert!(
        preview
            .iter()
            .any(|line| line == "Backup only · repository/only-desktop.txt")
    );
    assert!(!preview.iter().any(|line| line.contains("same.txt")));
    let target = directory.path().join("review");
    assert!(
        restore_or_preview(
            point.path.clone(),
            RecoveryCode::parse(&code.expose())?,
            Some(target.clone()),
            None,
            None
        )
        .is_err()
    );
    assert!(!target.exists());
    let (staged, pending) =
        restore_or_preview(point.path, code, Some(target.clone()), review, None)?;
    assert!(pending.is_none());
    let prefix = staged
        .iter()
        .find_map(|line| line.strip_prefix("repository · "))
        .context("missing folder mapping")?;
    assert_eq!(
        fs::read_to_string(target.join(prefix).join("shared.txt"))?,
        "desktop edit"
    );
    assert_eq!(
        fs::read_to_string(laptop.join("shared.txt"))?,
        "laptop edit"
    );
    assert_eq!(
        fs::read_to_string(desktop.join("shared.txt"))?,
        "desktop edit"
    );
    assert!(preferences.shares.is_empty());
    assert!(project_sources(&preferences, BTreeSet::from([laptop, desktop])).is_err());
    Ok(())
}
