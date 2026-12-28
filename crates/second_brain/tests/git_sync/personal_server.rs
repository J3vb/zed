use super::*;

#[test]
fn personal_server_pauses_existing_git_worker_and_initial_fetch() {
    let fixture = TwoPcGitFixture::new();
    let gate = Arc::new(second_brain::sync::GitSyncGate::default());
    gate.set_paused(true);
    let before = run_git(&fixture.pc_a_dir, &["rev-parse", "HEAD"]);
    let create = |title: &str| {
        fixture
            .pc_a_brain
            .create_note(CreateNoteRequest {
                title: title.into(),
                project: None,
                folder: None,
                tags: Vec::new(),
                content: "For the laptop".into(),
                updated_by: None,
            })
            .expect("write local note")
    };
    create("Before startup");
    let sync = second_brain::GitSyncCoordinator::start_with_gate(
        fixture.pc_a_brain.clone(),
        fast_sync_config("laptop", true),
        None,
        gate.clone(),
    )
    .expect("start paused worker");
    assert!(sync.sync_now().is_err());
    assert_eq!(sync.status(), SyncStatus::default());
    assert_eq!(run_git(&fixture.pc_a_dir, &["rev-parse", "HEAD"]), before);

    gate.set_paused(false);
    sync.sync_now().expect("standalone sync");
    let standalone = run_git(&fixture.pc_a_dir, &["rev-parse", "HEAD"]);
    assert_ne!(standalone, before);
    gate.set_paused(true);
    gate.wait_for_idle();
    create("After startup");
    sync.notify_local_change();
    assert!(sync.sync_now().is_err());
    assert_eq!(
        run_git(&fixture.pc_a_dir, &["rev-parse", "HEAD"]),
        standalone
    );
    assert_eq!(
        run_git(&fixture.remote_dir, &["rev-parse", "HEAD"]),
        standalone
    );
}
