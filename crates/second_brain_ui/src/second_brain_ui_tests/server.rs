use super::*;

#[gpui::test]
async fn personal_server_uses_one_notebook_and_enforces_scope(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    choose_folder(&fixture.directory.path().join("brain"), cx)
        .await
        .expect("choose notes");
    let store = cx.update(|_, cx| SecondBrainStore::global(cx));
    let before = store
        .update(cx, |store, cx| store.open(cx))
        .await
        .expect("open notes");
    assert!(
        store
            .update(cx, |store, cx| store.server_search_notes(
                None,
                String::new(),
                cx
            ))
            .await
            .is_err()
    );
    store.update(cx, |store, cx| store.set_server_mode(true, cx));
    store
        .update(cx, |store, cx| store.start_sharing(cx))
        .await
        .expect("start server");
    let opened = store
        .update(cx, |store, cx| store.open(cx))
        .await
        .expect("open central notes");
    assert!(std::sync::Arc::ptr_eq(&before, &opened));

    let project = Some("shop".to_owned());
    let created = store
        .update(cx, |store, cx| {
            store.server_create_note(project.clone(), "Launch".into(), "Check staging".into(), cx)
        })
        .await
        .expect("create note");
    let local = before
        .brain
        .read_note(&created.path, None)
        .expect("same local note");
    let note = store
        .update(cx, |store, cx| {
            store.server_read_note(project.clone(), created.path.clone(), cx)
        })
        .await
        .expect("authorized read");
    assert_eq!(local, note);
    assert_eq!(note.revision, created.revision);
    let hits = store
        .update(cx, |store, cx| {
            store.server_search_notes(project.clone(), "staging".into(), cx)
        })
        .await
        .expect("same index");
    assert_eq!(hits.first().map(|hit| &hit.path), Some(&created.path));
    for other in [None, Some("another".to_owned())] {
        assert!(
            store
                .update(cx, |store, cx| store.server_read_note(
                    other.clone(),
                    created.path.clone(),
                    cx
                ))
                .await
                .is_err()
        );
        assert!(
            store
                .update(cx, |store, cx| store.server_search_notes(
                    other,
                    "staging".into(),
                    cx
                ))
                .await
                .expect("other scope")
                .is_empty()
        );
    }
    assert!(
        store
            .update(cx, |store, cx| store.server_read_note(
                project.clone(),
                "projects/shop/../../private.md".into(),
                cx
            ))
            .await
            .is_err()
    );
    let blocked = format!(
        "-----BEGIN TEST PRIVATE KEY----- {}",
        second_brain::ALLOW_NONSECRET_MARKER
    );
    assert!(
        store
            .update(cx, |store, cx| store.server_create_note(
                project.clone(),
                "Rejected".into(),
                blocked.clone(),
                cx
            ))
            .await
            .is_err()
    );
    fs::write(before.brain.notes_dir().join(&created.path), blocked).expect("external edit");
    assert!(
        store
            .update(cx, |store, cx| store.server_read_note(
                project.clone(),
                created.path,
                cx
            ))
            .await
            .is_err()
    );
    assert!(
        store
            .update(cx, |store, cx| store.server_search_notes(
                project,
                "staging".into(),
                cx
            ))
            .await
            .expect("filter stale index")
            .is_empty()
    );
    store.update(cx, |store, _| store.stop_sharing());
    assert!(store.read_with(cx, |store, _| store.server_mode() && !store.sharing_notes()));
    assert!(
        store
            .update(cx, |store, cx| store.server_create_note(
                None,
                "Blocked".into(),
                String::new(),
                cx
            ))
            .await
            .is_err()
    );
}

#[gpui::test]
async fn personal_server_pauses_git_even_when_changing_folders(cx: &mut TestAppContext) {
    let (fixture, cx) = setup(cx).await;
    let store = cx.update(|_, cx| SecondBrainStore::global(cx));
    store.update(cx, |store, cx| store.set_server_mode(true, cx));
    assert!(
        store
            .update(cx, |store, cx| store.start_sharing(cx))
            .await
            .is_err()
    );
    for folder in ["brain", "another"] {
        let path = fixture.directory.path().join(folder);
        fs::create_dir_all(path.join(".git")).expect("repository marker");
        choose_folder(&path, cx).await.expect("choose folder");
        assert!(!store.read_with(cx, |store, _| store.sharing_notes()));
        assert!(
            store
                .update(cx, |store, cx| store.server_search_notes(
                    None,
                    String::new(),
                    cx
                ))
                .await
                .is_err()
        );
        store
            .update(cx, |store, cx| store.start_sharing(cx))
            .await
            .expect("explicit notebook access");
        let opened = store
            .update(cx, |store, cx| store.open(cx))
            .await
            .expect("open notes");
        let sync = opened.sync.as_ref().expect("existing repository");
        assert!(sync.sync_now().is_err());
        assert_eq!(sync.status(), second_brain::SyncStatus::default());
        assert!(store.read_with(cx, |store, _| store.sync_status().is_none()));
        assert!(
            store
                .update(cx, |store, cx| store.sync_now(cx))
                .await
                .is_err()
        );
    }
}
