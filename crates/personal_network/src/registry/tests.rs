use super::*;
use crate::{
    SharedProject,
    tests::{approve, command, project},
};
use tempfile::tempdir;

#[test]
fn unavailable_storage_cannot_acknowledge_work() -> Result<()> {
    let directory = tempdir()?;
    let store = Registry::open(directory.path(), Uuid::new_v4(), true)?;
    let mut gate = Gate::new(vec![project()]);
    let session = approve(&mut gate, &store, "abc")?;
    let command = command();
    store.connection.exec("PRAGMA query_only=ON")?()?;
    assert!(matches!(
        store.admit(&gate, &session, &command),
        Err(Problem::Storage)
    ));
    assert_eq!(store.latest_sequence()?, 0);
    assert!(
        store
            .status(&gate, &session, "local", command.id)?
            .is_none()
    );
    store.connection.exec("PRAGMA query_only=OFF")?()?;
    assert!(matches!(
        store.admit(&gate, &session, &command)?,
        Admission::Start(_)
    ));
    Ok(())
}

#[test]
fn reconnect_pages_preserve_order_across_large_results() -> Result<()> {
    let directory = tempdir()?;
    let store = Registry::open(directory.path(), Uuid::new_v4(), true)?;
    let mut gate = Gate::new(vec![project()]);
    let id = Uuid::new_v4().simple().to_string();
    let session = approve(&mut gate, &store, &id)?;
    let mut ids = Vec::new();
    for size in [220, 220, 110, 512, 16] {
        let prompt = command();
        store.admit(&gate, &session, &prompt)?;
        store.publish(
            prompt.id,
            Progress::new(Phase::Complete, "x".repeat(size * 1024)),
        )?;
        ids.push(prompt.id);
    }
    let mut received = Vec::new();
    let mut cursor = 0;
    for expected in [1, 2, 1, 1, 0] {
        let page = store.changes(&gate, &session, "local", cursor)?;
        assert_eq!(page.len(), expected);
        for update in page {
            assert!(update.sequence > cursor);
            cursor = update.sequence;
            received.push(update.id);
        }
    }
    assert_eq!(received, ids);
    Ok(())
}

#[test]
fn previously_allowed_results_cannot_hide_newer_accessible_results() -> Result<()> {
    let directory = tempdir()?;
    let store = Registry::open(directory.path(), Uuid::new_v4(), true)?;
    let mut gate = Gate::new(vec![SharedProject {
        rights: Rights {
            agent: true,
            terminal: true,
            ..Rights::default()
        },
        ..project()
    }]);
    let session = approve(&mut gate, &store, "a")?;
    for _ in 0..34 {
        let hidden = Command {
            action: Action::Terminal {
                command: "example".into(),
            },
            ..command()
        };
        store.admit(&gate, &session, &hidden)?;
        store.publish(hidden.id, Progress::new(Phase::Complete, "private"))?;
    }
    let visible = command();
    store.admit(&gate, &session, &visible)?;
    let published = store.publish(visible.id, Progress::new(Phase::Complete, "visible"))?;
    let mut reduced = Gate::new(vec![project()]);
    let session = approve(&mut reduced, &store, "a")?;
    let changes = store.changes(&reduced, &session, "local", 0)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(changes.first().context("missing prompt")?.id, visible.id);
    store.expire_results(timestamp() + 1)?;
    store.expire_results(timestamp() + 1)?;
    let changes = store.changes(&reduced, &session, "local", published.sequence)?;
    assert_eq!(changes.len(), 1);
    assert_eq!(
        changes.first().context("missing expiry")?.progress.phase,
        Phase::Expired
    );
    assert!(matches!(
        store.admit(&reduced, &session, &visible)?,
        Admission::Existing(_)
    ));
    Ok(())
}
