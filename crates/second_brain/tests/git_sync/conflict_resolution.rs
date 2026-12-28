use super::*;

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
