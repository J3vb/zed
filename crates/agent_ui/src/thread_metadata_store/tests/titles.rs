use super::*;

#[test]
fn test_thread_metadata_title_prefers_override() {
    let mut metadata = make_metadata(
        "session-1",
        "Agent Generated Title",
        Utc::now(),
        PathList::default(),
    );
    metadata.title_override = Some("User Title".into());

    assert_eq!(metadata.title().as_deref(), Some("User Title"));
    assert_eq!(metadata.display_title().as_ref(), "User Title");

    metadata.title_override = None;
    assert_eq!(metadata.title().as_deref(), Some("Agent Generated Title"));
    assert_eq!(metadata.display_title().as_ref(), "Agent Generated Title");
}

#[gpui::test]
async fn test_database_preserves_legacy_session_ids(_cx: &mut TestAppContext) {
    let legacy_session_id = acp_v1::SessionId::new("legacy/session:opaque-☃");
    let thread_id = ThreadId::new();
    let db = ThreadMetadataDb(gpui::block_on(db::open_test_db::<ThreadMetadataDb>(
        "THREAD_METADATA_DB_LEGACY_SESSION_IDS",
    )));

    db.write({
        let session_id = legacy_session_id.0.clone();
        move |connection| {
            connection.exec_bound::<(ThreadId, Arc<str>)>(
                "INSERT INTO sidebar_threads \
                     (thread_id, session_id, title, updated_at, archived) \
                     VALUES (?1, ?2, 'Legacy thread', '2025-01-15T10:00:00Z', 0)",
            )?((thread_id, session_id))
        }
    })
    .await
    .expect("legacy session should be stored as plain text");

    let mut metadata = db
        .list()
        .expect("legacy metadata should load")
        .pop()
        .expect("legacy thread should exist");
    assert_eq!(
        metadata.session_id,
        Some(acp::SessionId::new(legacy_session_id.0.clone()))
    );
    assert_eq!(metadata.thread_id, thread_id);

    metadata.title_override = Some("Renamed legacy thread".into());
    db.save(metadata)
        .await
        .expect("v2 session metadata should save");
    let stored_session_id = db
        .select_row_bound::<ThreadId, Arc<str>>(
            "SELECT session_id FROM sidebar_threads WHERE thread_id = ?1",
        )
        .expect("session ID query should prepare")(thread_id)
    .expect("session ID query should succeed")
    .expect("stored session ID should exist");
    assert_eq!(acp_v1::SessionId::new(stored_session_id), legacy_session_id);
}

#[gpui::test]
async fn test_database_round_trips_title_override(_cx: &mut TestAppContext) {
    let now = Utc::now();
    let mut metadata = make_metadata(
        "session-1",
        "Agent Generated Title",
        now,
        PathList::new(&[Path::new("/project-a")]),
    );
    metadata.title_override = Some("User Title".into());

    let thread = std::thread::current();
    let test_name = thread.name().unwrap_or("unknown_test");
    let db_name = format!("THREAD_METADATA_DB_{}", test_name);
    let db = ThreadMetadataDb(gpui::block_on(db::open_test_db::<ThreadMetadataDb>(
        &db_name,
    )));

    db.save(metadata).await.unwrap();

    let rows = db.list().unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title.as_deref(), Some("Agent Generated Title"));
    assert_eq!(rows[0].title_override.as_deref(), Some("User Title"));
    assert_eq!(rows[0].title().as_deref(), Some("User Title"));
}

#[gpui::test]
async fn test_store_set_title_override_updates_cached_metadata(cx: &mut TestAppContext) {
    init_test(cx);

    let metadata = make_metadata(
        "session-1",
        "Agent Generated Title",
        Utc::now(),
        PathList::default(),
    );
    let thread_id = metadata.thread_id;

    cx.update(|cx| {
        let store = ThreadMetadataStore::global(cx);
        store.update(cx, |store, cx| {
            store.save(metadata, cx);
            store.set_title_override(thread_id, "User Title".into(), cx);
        });
    });

    cx.run_until_parked();

    cx.update(|cx| {
        let store = ThreadMetadataStore::global(cx);
        let store = store.read(cx);
        let metadata = store.entry(thread_id).expect("metadata should be cached");
        assert_eq!(metadata.title.as_deref(), Some("Agent Generated Title"));
        assert_eq!(metadata.title_override.as_deref(), Some("User Title"));
        assert_eq!(metadata.display_title().as_ref(), "User Title");
    });
}

#[gpui::test]
async fn test_store_set_generated_title_clears_title_override(cx: &mut TestAppContext) {
    init_test(cx);

    let mut metadata = make_metadata(
        "session-1",
        "Old Generated Title",
        Utc::now(),
        PathList::default(),
    );
    metadata.title_override = Some("User Title".into());
    let thread_id = metadata.thread_id;

    cx.update(|cx| {
        let store = ThreadMetadataStore::global(cx);
        store.update(cx, |store, cx| {
            store.save(metadata, cx);
            store.set_generated_title(thread_id, "New Generated Title".into(), cx);
        });
    });

    cx.run_until_parked();

    cx.update(|cx| {
        let store = ThreadMetadataStore::global(cx);
        let store = store.read(cx);
        let metadata = store.entry(thread_id).expect("metadata should be cached");
        assert_eq!(metadata.title.as_deref(), Some("New Generated Title"));
        assert_eq!(metadata.title_override, None);
        assert_eq!(metadata.display_title().as_ref(), "New Generated Title");
    });
}
