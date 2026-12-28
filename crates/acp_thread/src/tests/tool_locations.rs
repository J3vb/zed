use super::*;

#[test]
fn test_tool_location_conversions_preserve_raw_paths_and_item_metadata() {
    let meta = acp_v2::Meta::from_iter([("location".into(), json!({"nested": [1, 2]}))]);
    for path in [
        PathBuf::from("src//./../file.rs"),
        PathBuf::from(path!("/project//./../file.rs")),
    ] {
        let location = ToolCallLocation::from(
            acp_v1::ToolCallLocation::new(path.clone())
                .line(7)
                .meta(meta.clone()),
        );
        assert_eq!(location.path.as_os_str(), path.as_os_str());
        assert_eq!(location.line, Some(7));
        assert_eq!(location.meta.as_ref(), Some(&meta));
    }

    let path = PathBuf::from(path!("/project//./../file.rs"));
    let location = ToolCallLocation::from(
        acp_v2::ToolCallLocation::new(acp_v2::AbsolutePath::new(path.clone()))
            .line(7)
            .meta(meta.clone()),
    );
    assert_eq!(location.path.as_os_str(), path.as_os_str());
    assert_eq!(location.line, Some(7));
    assert_eq!(location.meta.as_ref(), Some(&meta));

    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStringExt;

        let path = PathBuf::from(std::ffi::OsString::from_vec(b"src//./\xff.rs".to_vec()));
        let location = ToolCallLocation::from(
            acp_v1::ToolCallLocation::new(path.clone())
                .line(7)
                .meta(meta.clone()),
        );
        assert_eq!(location.path.as_os_str(), path.as_os_str());
        assert_eq!(location.line, Some(7));
        assert_eq!(location.meta.as_ref(), Some(&meta));
    }
}

#[test]
fn test_tool_location_equality_preserves_raw_path_spelling() {
    let location = ToolCallLocation {
        path: PathBuf::from("src/file.rs"),
        line: Some(7),
        meta: Some(acp_v2::Meta::from_iter([("location".into(), json!(true))])),
    };
    assert_eq!(location, location.clone());
    for spelling in ["src//file.rs", "src/./file.rs", "src/../src/file.rs"] {
        let changed = ToolCallLocation {
            path: PathBuf::from(spelling),
            ..location.clone()
        };
        assert_ne!(location, changed, "{spelling}");
    }
    assert_ne!(
        location,
        ToolCallLocation {
            line: None,
            ..location.clone()
        }
    );
    assert_ne!(
        location,
        ToolCallLocation {
            meta: None,
            ..location.clone()
        }
    );
}

#[gpui::test]
async fn test_tool_locations_preserve_item_metadata_and_patch_semantics(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/project"), json!({"file.rs": "first\nsecond\n"}))
        .await;
    let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/project"))]), cx)
        })
        .await
        .expect("session");
    let id = acp_v2::ToolCallId::new("location-migration");
    let relative = ToolCallLocation {
        path: PathBuf::from("src//./file.rs"),
        line: Some(1),
        meta: Some(acp_v2::Meta::from_iter([("location".into(), json!(true))])),
    };
    thread.update(cx, |thread, cx| {
        thread
            .upsert_tool_call(
                acp_v1::ToolCall::new("location-migration", "Read").locations(vec![
                    acp_v1::ToolCallLocation::new(relative.path.clone())
                        .line(relative.line)
                        .meta(relative.meta.clone()),
                ]),
                cx,
            )
            .expect("native relative location");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.locations, vec![relative.clone()]);
        thread
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("location-migration"), cx)
            .expect("omitted locations");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.locations,
            vec![relative.clone()]
        );
    });
    cx.run_until_parked();

    let absolute = ToolCallLocation {
        path: PathBuf::from(path!("/project/file.rs")),
        ..relative.clone()
    };
    thread.update(cx, |thread, cx| {
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("location-migration").locations(vec![
                    acp_v2::ToolCallLocation::new(acp_v2::AbsolutePath::new(absolute.path.clone()))
                        .line(absolute.line)
                        .meta(absolute.meta.clone()),
                ]),
                cx,
            )
            .expect("v2 replaces native relative location");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.locations,
            vec![absolute.clone()]
        );
    });
    cx.run_until_parked();

    let respelled = ToolCallLocation {
        path: PathBuf::from(path!("/project//./file.rs")),
        ..absolute.clone()
    };
    assert_eq!(absolute.path, respelled.path);
    thread.update(cx, |thread, cx| {
        let (index, call) = thread.tool_call(&id).expect("tool");
        let (location, resolved) = thread.entries[index].location(0).expect("location");
        assert_eq!(location, absolute);
        assert!(resolved.is_some());
        let resolved_locations = call.resolved_locations.clone();
        thread
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("location-migration"), cx)
            .expect("omission preserves resolved projections");
        assert_eq!(
            thread.tool_call(&id).expect("tool").1.resolved_locations,
            resolved_locations
        );
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("location-migration").locations(vec![
                    acp_v2::ToolCallLocation::new(acp_v2::AbsolutePath::new(
                        respelled.path.clone(),
                    ))
                    .line(respelled.line)
                    .meta(respelled.meta.clone()),
                ]),
                cx,
            )
            .expect("component-equivalent spelling replaces canonical location");
        let (index, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.locations, vec![respelled.clone()]);
        assert!(call.resolved_locations.is_empty());
        assert_eq!(
            thread.entries[index].location(0),
            Some((respelled.clone(), None))
        );
    });
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        let (index, _) = thread.tool_call(&id).expect("tool");
        let (location, resolved) = thread.entries[index].location(0).expect("location");
        assert_eq!(location, respelled);
        assert!(resolved.is_some(), "refreshed projection");
        thread
            .update_tool_call(
                acp_v1::ToolCallUpdate::new(
                    "location-migration",
                    acp_v1::ToolCallUpdateFields::new().locations(vec![
                        acp_v1::ToolCallLocation::new(relative.path.clone())
                            .line(relative.line)
                            .meta(relative.meta.clone()),
                    ]),
                ),
                cx,
            )
            .expect("v1 replaces absolute location with relative location");
        let (index, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.locations, vec![relative.clone()]);
        assert!(call.resolved_locations.is_empty());
        assert_eq!(
            thread.entries[index].location(0),
            Some((relative.clone(), None))
        );
    });
    cx.run_until_parked();
    thread.update(cx, |thread, cx| {
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("location-migration")
                    .locations(None::<Vec<acp_v2::ToolCallLocation>>),
                cx,
            )
            .expect("explicit null clears locations");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert!(call.locations.is_empty());
        assert!(call.resolved_locations.is_empty());
    });
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        let (index, call) = thread.tool_call(&id).expect("tool");
        assert!(call.locations.is_empty());
        assert!(call.resolved_locations.is_empty());
        assert!(thread.entries[index].location(0).is_none());
    });
}

#[gpui::test]
async fn test_tool_location_clear_ignores_pending_resolution(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(path!("/project"), json!({"file.rs": "first\nsecond\n"}))
        .await;
    let project = Project::test(fs, [Path::new(path!("/project"))], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/project"))]), cx)
        })
        .await
        .expect("session");
    let id = acp_v2::ToolCallId::new("locations");
    thread.update(cx, |thread, cx| {
            thread.upsert_wire_tool_call(
                serde_json::from_value(json!({
                    "toolCallId": "locations",
                    "locations": [{"path": path!("/project/file.rs"), "line": 2, "_meta": {"location": true}}]
                })).expect("location patch"),
                cx,
            ).expect("new locations");
            let (_, call) = thread.tool_call(&id).expect("tool");
            assert_eq!(call.locations[0].path, PathBuf::from(path!("/project/file.rs")));
            assert_eq!(call.locations[0].line, Some(2));
            assert_eq!(call.locations[0].meta, Some(acp_v1::Meta::from_iter([("location".into(), json!(true))])));
            thread.upsert_wire_tool_call(
                serde_json::from_value(json!({"toolCallId": "locations", "locations": null})).expect("clear locations"),
                cx,
            ).expect("clear before the previous lookup finishes");
        });
    cx.run_until_parked();
    thread.read_with(cx, |thread, cx| {
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert!(call.locations.is_empty());
        assert!(call.resolved_locations.is_empty());
        assert!(thread.project.read(cx).agent_location().is_none());
    });
}

#[gpui::test]
async fn test_tool_call_location_resolves_external_file(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        path!("/tmp/skills/test-skill"),
        json!({ "SKILL.md": "skill body\nsecond line" }),
    )
    .await;
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/project"))]), cx)
        })
        .await
        .unwrap();

    let skill_path = std::path::PathBuf::from(path!("/tmp/skills/test-skill/SKILL.md"));
    thread
        .update(cx, |thread, cx| {
            thread.handle_session_update(
                acp_v1::SessionUpdate::ToolCall(
                    acp_v1::ToolCall::new("write_file", "Write SKILL.md")
                        .kind(acp_v1::ToolKind::Edit)
                        .status(acp_v1::ToolCallStatus::Completed)
                        .locations(vec![
                            acp_v1::ToolCallLocation::new(skill_path.clone()).line(2),
                        ]),
                ),
                cx,
            )
        })
        .unwrap();

    cx.run_until_parked();

    thread.read_with(cx, |thread, cx| {
        let (tool_call_location, agent_location) = thread.entries[0]
            .location(0)
            .expect("external tool-call location");
        assert_eq!(tool_call_location.path, skill_path);
        let agent_location = agent_location.expect("external tool-call location should resolve");

        let buffer = agent_location
            .buffer
            .upgrade()
            .expect("resolved location should keep an open buffer");
        assert_eq!(buffer.read(cx).text(), "skill body\nsecond line");
        // ACP numbers lines from 1, so line 2 is the buffer's second row.
        assert_eq!(
            agent_location
                .position
                .to_point(&buffer.read(cx).snapshot())
                .row,
            1
        );
    });
}
