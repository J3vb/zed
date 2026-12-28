use super::*;

#[gpui::test(iterations = 5)]
async fn concurrent_edits_preserve_the_other_draft(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({ "file.txt": "original" }))
        .await;
    let host = host_project(fs.clone(), root(), cx).await;
    trust(&host, cx);
    let version = match read(&host, "file.txt", cx).await {
        Response::Document { version, .. } => version,
        _ => panic!("missing test document"),
    };
    let edit = |id, text: &str, cx: &mut TestAppContext| {
        host.update(cx, |host, cx| {
            host.edit(
                id,
                "file.txt".into(),
                version.clone(),
                text.to_owned(),
                rights(),
                cx,
            )
        })
    };
    let first = Uuid::new_v4();
    let second = Uuid::new_v4();
    let (left, right) = futures::join!(edit(first, "one", cx), edit(second, "two", cx));
    let (winner, other, conflict_id) = match (left.phase, right.phase) {
        (Phase::Complete, Phase::Failed) => ("one", "two", second),
        (Phase::Failed, Phase::Complete) => ("two", "one", first),
        phases => panic!("expected exactly one accepted edit, got {phases:?}"),
    };
    host.read_with(cx, |host, _| {
        let conflict = host.conflict(conflict_id).expect("retained conflict");
        assert_eq!(conflict.current, winner);
        assert_eq!(conflict.draft, other);
        assert_ne!(conflict.version, version);
    });
    assert_eq!(
        fs.load(&root().join("file.txt")).await.expect("saved file"),
        winner
    );
    assert!(
        matches!(read(&host, "file.txt", cx).await, Response::Document { text, .. } if text == winner)
    );
}

#[gpui::test]
async fn edits_share_the_live_laptop_buffer(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({"file.txt": "saved"})).await;
    let host = host_project(fs.clone(), root(), cx).await;
    trust(&host, cx);
    let buffer = host
        .update(cx, |host, cx| {
            let path = host
                .project
                .read(cx)
                .find_project_path(Path::new("file.txt"), cx)
                .expect("test path");
            host.project
                .update(cx, |project, cx| project.open_buffer(path, cx))
        })
        .await
        .expect("test buffer");
    buffer.update(cx, |buffer, cx| buffer.set_text("unsaved", cx));
    let version = match read(&host, "file.txt", cx).await {
        Response::Document { version, text, .. } if text == "unsaved" => version,
        _ => panic!("expected unsaved laptop text"),
    };
    let known_version = Uuid::parse_str(&version).expect("document version");
    let refresh = |cx: &mut TestAppContext| {
        host.update(cx, |host, cx| {
            host.query(
                Query::Document {
                    path: "file.txt".into(),
                    known_version: Some(known_version),
                },
                cx,
            )
        })
    };
    assert!(matches!(refresh(cx).await, Response::NotModified));
    buffer.update(cx, |buffer, cx| buffer.set_text("newer", cx));
    assert!(matches!(refresh(cx).await, Response::Document { text, .. } if text == "newer"));
    let id = Uuid::new_v4();
    let conflict = host
        .update(cx, |host, cx| {
            host.edit(id, "file.txt".into(), version, "draft".into(), rights(), cx)
        })
        .await;
    assert_eq!(conflict.phase, Phase::Failed);
    assert!(conflict.text.contains("newer") && conflict.text.contains("draft"));
    assert_eq!(buffer.read_with(cx, |buffer, _| buffer.text()), "newer");
    let version = host.read_with(cx, |host, _| {
        host.conflict(id).expect("conflict").version.clone()
    });
    let accepted = host
        .update(cx, |host, cx| {
            host.edit(
                Uuid::new_v4(),
                "file.txt".into(),
                version,
                "merged".into(),
                rights(),
                cx,
            )
        })
        .await;
    assert_eq!(accepted.phase, Phase::Complete);
    assert_eq!(buffer.read_with(cx, |buffer, _| buffer.text()), "merged");
    assert_eq!(
        fs.load(&root().join("file.txt")).await.expect("on disk"),
        "saved"
    );
}

#[gpui::test]
async fn stale_disk_write_cannot_overwrite_a_file_before_watcher_delivery(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({"file.txt": "saved"})).await;
    let host = host_project(fs.clone(), root(), cx).await;
    trust(&host, cx);
    let version = match read(&host, "file.txt", cx).await {
        Response::Document { version, .. } => version,
        _ => panic!("missing test document"),
    };
    fs.pause_events();
    let path = root().join("file.txt");
    fs.insert_file(&path, b"external edit".to_vec()).await;
    let id = Uuid::new_v4();
    let outcome = host
        .update(cx, |host, cx| {
            host.edit(
                id,
                "file.txt".into(),
                version,
                "desktop edit".into(),
                rights(),
                cx,
            )
        })
        .await;
    assert_eq!(outcome.phase, Phase::Failed);
    assert_eq!(fs.load(&path).await.expect("test file"), "external edit");
    host.read_with(cx, |host, _| {
        let conflict = host.conflict(id).expect("retained disk conflict");
        assert_eq!(conflict.current, "saved");
        assert_eq!(conflict.draft, "desktop edit");
        assert_eq!(conflict.disk.as_deref(), Some("external edit"));
    });
    fs.unpause_events_and_flush();
}

#[gpui::test]
async fn changed_roots_invalidate_the_share(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({"file.txt": "saved"})).await;
    let other = root().with_file_name("new-folder");
    fs.insert_tree(&other, json!({"other.txt": "separate"}))
        .await;
    let host = host_project(fs, root(), cx).await;
    trust(&host, cx);
    let additional = host
        .update(cx, |host, cx| {
            host.project.update(cx, |project, cx| {
                project.find_or_create_worktree(&other, true, cx)
            })
        })
        .await
        .expect("add new folder");
    cx.run_until_parked();
    assert!(matches!(
        host.update(cx, |host, cx| host.query(
            Query::Files {
                search: String::new()
            },
            cx
        ))
        .await,
        Response::Error(Problem::Denied)
    ));
    assert!(matches!(
        read(&host, "file.txt", cx).await,
        Response::Error(Problem::Denied)
    ));
    assert_eq!(
        host.update(cx, |host, cx| host.start_terminal(
            Uuid::new_v4(),
            "echo denied".into(),
            rights(),
            true,
            cx
        )),
        Err(Problem::Denied)
    );
    drop(additional);
}

#[gpui::test]
async fn find_a_file_beyond_the_first_hundred_without_exposing_hidden_entries(
    cx: &mut TestAppContext,
) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    let mut files = serde_json::Map::new();
    for index in 0..150 {
        files.insert(format!("example-{index:03}.txt"), json!("sample"));
    }
    files.insert(".env".into(), json!("hidden"));
    fs.insert_tree(root(), serde_json::Value::Object(files))
        .await;
    let host = host_project(fs, root(), cx).await;
    for (query, expected) in [("", 101), (" EXAMPLE-149 ", 1), (".env", 0)] {
        let response = host
            .update(cx, |host, cx| {
                host.query(
                    Query::Files {
                        search: query.into(),
                    },
                    cx,
                )
            })
            .await;
        let Response::Entries(entries) = response else {
            panic!("file list expected")
        };
        assert_eq!(entries.len(), expected);
        if expected == 1 {
            assert_eq!(entries.first().expect("found file").0, "example-149.txt");
        }
    }
}
