use super::*;

// ── ThreadWorktreePaths tests ──────────────────────────────────────

/// Helper to build a `ThreadWorktreePaths` from (main, folder) pairs.
fn make_worktree_paths(pairs: &[(&str, &str)]) -> WorktreePaths {
    let (mains, folders): (Vec<&Path>, Vec<&Path>) = pairs
        .iter()
        .map(|(m, f)| (Path::new(*m), Path::new(*f)))
        .unzip();
    WorktreePaths::from_path_lists(PathList::new(&mains), PathList::new(&folders)).unwrap()
}

#[test]
fn test_thread_worktree_paths_full_add_then_remove_cycle() {
    // Full scenario from the issue:
    //   1. Start with linked worktree selectric → zed
    //   2. Add cloud
    //   3. Remove zed

    let mut paths = make_worktree_paths(&[("/projects/zed", "/worktrees/selectric/zed")]);

    // Step 2: add cloud
    paths.add_path(Path::new("/projects/cloud"), Path::new("/projects/cloud"));

    assert_eq!(paths.ordered_pairs().count(), 2);
    assert_eq!(
        paths.folder_path_list(),
        &PathList::new(&[
            Path::new("/worktrees/selectric/zed"),
            Path::new("/projects/cloud"),
        ])
    );
    assert_eq!(
        paths.main_worktree_path_list(),
        &PathList::new(&[Path::new("/projects/zed"), Path::new("/projects/cloud"),])
    );

    // Step 3: remove zed
    paths.remove_main_path(Path::new("/projects/zed"));

    assert_eq!(paths.ordered_pairs().count(), 1);
    assert_eq!(
        paths.folder_path_list(),
        &PathList::new(&[Path::new("/projects/cloud")])
    );
    assert_eq!(
        paths.main_worktree_path_list(),
        &PathList::new(&[Path::new("/projects/cloud")])
    );
}

#[test]
fn test_thread_worktree_paths_add_is_idempotent() {
    let mut paths = make_worktree_paths(&[("/projects/zed", "/projects/zed")]);

    paths.add_path(Path::new("/projects/zed"), Path::new("/projects/zed"));

    assert_eq!(paths.ordered_pairs().count(), 1);
}

#[test]
fn test_thread_worktree_paths_add_replaces_main_path_of_existing_folder() {
    let mut paths = make_worktree_paths(&[
        ("/projects/zed", "/worktrees/selectric/zed"),
        ("/projects/cloud", "/projects/cloud"),
    ]);

    paths.add_path(
        Path::new("/projects/zed-renamed"),
        Path::new("/worktrees/selectric/zed"),
    );

    assert_eq!(
        paths
            .ordered_pairs()
            .map(|(main_path, folder_path)| (main_path.as_path(), folder_path.as_path()))
            .collect::<Vec<_>>(),
        [
            (
                Path::new("/projects/zed-renamed"),
                Path::new("/worktrees/selectric/zed")
            ),
            (Path::new("/projects/cloud"), Path::new("/projects/cloud")),
        ]
    );
}

#[test]
fn test_thread_worktree_paths_remove_nonexistent_is_noop() {
    let mut paths = make_worktree_paths(&[("/projects/zed", "/worktrees/selectric/zed")]);

    paths.remove_main_path(Path::new("/projects/nonexistent"));

    assert_eq!(paths.ordered_pairs().count(), 1);
}

#[test]
fn test_thread_worktree_paths_from_path_lists_preserves_association() {
    let folder = PathList::new(&[
        Path::new("/worktrees/selectric/zed"),
        Path::new("/projects/cloud"),
    ]);
    let main = PathList::new(&[Path::new("/projects/zed"), Path::new("/projects/cloud")]);

    let paths = WorktreePaths::from_path_lists(main, folder).unwrap();

    let pairs: Vec<_> = paths
        .ordered_pairs()
        .map(|(m, f)| (m.clone(), f.clone()))
        .collect();
    assert_eq!(pairs.len(), 2);
    assert!(pairs.contains(&(
        PathBuf::from("/projects/zed"),
        PathBuf::from("/worktrees/selectric/zed")
    )));
    assert!(pairs.contains(&(
        PathBuf::from("/projects/cloud"),
        PathBuf::from("/projects/cloud")
    )));
}

#[test]
fn test_thread_worktree_paths_main_deduplicates_linked_worktrees() {
    // Two linked worktrees of the same main repo: the main_worktree_path_list
    // deduplicates because PathList stores unique sorted paths, but
    // ordered_pairs still has both entries.
    let paths = make_worktree_paths(&[
        ("/projects/zed", "/worktrees/selectric/zed"),
        ("/projects/zed", "/worktrees/feature/zed"),
    ]);

    // main_worktree_path_list has the duplicate main path twice
    // (PathList keeps all entries from its input)
    assert_eq!(paths.ordered_pairs().count(), 2);
    assert_eq!(
        paths.folder_path_list(),
        &PathList::new(&[
            Path::new("/worktrees/selectric/zed"),
            Path::new("/worktrees/feature/zed"),
        ])
    );
    assert_eq!(
        paths.main_worktree_path_list(),
        &PathList::new(&[Path::new("/projects/zed"), Path::new("/projects/zed"),])
    );
}

#[test]
fn test_thread_worktree_paths_mismatched_lengths_returns_error() {
    let folder = PathList::new(&[
        Path::new("/worktrees/selectric/zed"),
        Path::new("/projects/cloud"),
    ]);
    let main = PathList::new(&[Path::new("/projects/zed")]);

    let result = WorktreePaths::from_path_lists(main, folder);
    assert!(result.is_err());
}

/// Regression test: archiving a thread created in a git worktree must
/// preserve the thread's folder paths so that restoring it later does
/// not prompt the user to re-associate a project.
#[gpui::test]
async fn test_archived_thread_retains_paths_after_worktree_removal(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        "/worktrees/feature",
        serde_json::json!({ "src": { "main.rs": "" } }),
    )
    .await;
    let project = Project::test(fs, [Path::new("/worktrees/feature")], cx).await;
    let connection = StubAgentConnection::new();

    let (panel, mut vcx) = setup_panel_with_project(project.clone(), cx);
    crate::test_support::open_thread_with_connection(&panel, connection, &mut vcx);

    let thread = panel.read_with(&vcx, |panel, cx| panel.active_agent_thread(cx).unwrap());
    let thread_id = crate::test_support::active_thread_id(&panel, &vcx);

    // Push content so the event handler saves metadata with the
    // project's worktree paths.
    thread.update_in(&mut vcx, |thread, _window, cx| {
        thread.push_user_content_block(None, "Hello".into(), cx);
    });
    vcx.run_until_parked();

    // Verify paths were saved correctly.
    let (folder_paths_before, main_paths_before) = cx.read(|cx| {
        let store = ThreadMetadataStore::global(cx).read(cx);
        let entry = store.entry(thread_id).unwrap();
        assert!(
            !entry.folder_paths().is_empty(),
            "thread should have folder paths before archiving"
        );
        (
            entry.folder_paths().clone(),
            entry.main_worktree_paths().clone(),
        )
    });

    // Archive the thread.
    cx.update(|cx| {
        ThreadMetadataStore::global(cx).update(cx, |store, cx| {
            store.archive(thread_id, None, cx);
        });
    });
    cx.run_until_parked();

    // Remove the worktree from the project, simulating what the
    // archive flow does for linked git worktrees.
    let worktree_id = cx.update(|cx| {
        project
            .read(cx)
            .visible_worktrees(cx)
            .next()
            .unwrap()
            .read(cx)
            .id()
    });
    project.update(cx, |project, cx| {
        project.remove_worktree(worktree_id, cx);
    });
    cx.run_until_parked();

    // Trigger a thread event after archiving + worktree removal.
    // In production this happens when an async title-generation task
    // completes after the thread was archived.
    thread.update_in(&mut vcx, |thread, _window, cx| {
        thread.set_title("Generated title".into(), cx).detach();
    });
    vcx.run_until_parked();

    // The archived thread must still have its original folder paths.
    cx.read(|cx| {
        let store = ThreadMetadataStore::global(cx).read(cx);
        let entry = store.entry(thread_id).unwrap();
        assert!(entry.archived, "thread should still be archived");
        assert_eq!(
            entry.display_title().as_ref(),
            "Generated title",
            "title should still be updated for archived threads"
        );
        assert_eq!(
            entry.folder_paths(),
            &folder_paths_before,
            "archived thread must retain its folder paths after worktree \
                 removal + subsequent thread event, otherwise restoring it \
                 will prompt the user to re-associate a project"
        );
        assert_eq!(
            entry.main_worktree_paths(),
            &main_paths_before,
            "archived thread must retain its main worktree paths after \
                 worktree removal + subsequent thread event"
        );
    });
}
