use super::*;

#[gpui::test]
async fn test_provisional_title_replaced_by_real_title(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let set_title_calls = connection.set_title_calls.clone();

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    // Initial title is the default.
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.title(), None);
    });

    // Setting a provisional title updates the display title.
    thread.update(cx, |thread, cx| {
        thread.set_provisional_title("Hello, can you help…".into(), cx);
    });
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.title().as_ref().map(|s| s.as_str()),
            Some("Hello, can you help…")
        );
    });

    // The provisional title should NOT have propagated to the connection.
    assert_eq!(
        set_title_calls.borrow().len(),
        0,
        "provisional title should not propagate to the connection"
    );

    // When the real title arrives via set_title, it replaces the
    // provisional title and propagates to the connection.
    let task = thread.update(cx, |thread, cx| {
        thread.set_title("Helping with Rust question".into(), cx)
    });
    task.await.expect("set_title should succeed");
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.title().as_ref().map(|s| s.as_str()),
            Some("Helping with Rust question")
        );
    });
    assert_eq!(
        set_title_calls.borrow().as_slice(),
        &[SharedString::from("Helping with Rust question")],
        "real title should propagate to the connection"
    );
}

#[gpui::test]
async fn test_session_info_update_replaces_provisional_title_and_emits_event(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());

    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let title_updated_events = Rc::new(RefCell::new(0usize));
    let title_updated_events_for_subscription = title_updated_events.clone();
    thread.update(cx, |_thread, cx| {
        cx.subscribe(
            &thread,
            move |_thread, _event_thread, event: &AcpThreadEvent, _cx| {
                if matches!(event, AcpThreadEvent::TitleUpdated) {
                    *title_updated_events_for_subscription.borrow_mut() += 1;
                }
            },
        )
        .detach();
    });

    thread.update(cx, |thread, cx| {
        thread.set_provisional_title("Hello, can you help…".into(), cx);
    });
    assert_eq!(
        *title_updated_events.borrow(),
        1,
        "setting a provisional title should emit TitleUpdated"
    );

    let result = thread.update(cx, |thread, cx| {
        thread.handle_session_update(
            acp_v1::SessionUpdate::SessionInfoUpdate(
                acp_v1::SessionInfoUpdate::new().title("Helping with Rust question"),
            ),
            cx,
        )
    });
    result.expect("session info update should succeed");

    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.title().as_ref().map(|s| s.as_str()),
            Some("Helping with Rust question")
        );
        assert!(
            !thread.has_provisional_title(),
            "session info title update should clear provisional title"
        );
    });

    assert_eq!(
        *title_updated_events.borrow(),
        2,
        "session info title update should emit TitleUpdated"
    );

    cx.run_until_parked();
    let observer_notifications = Rc::new(RefCell::new(0));
    let _observer = thread.update(cx, |_, cx| {
        cx.observe_self({
            let observer_notifications = observer_notifications.clone();
            move |_, _| *observer_notifications.borrow_mut() += 1
        })
    });
    thread.update(cx, |thread, cx| {
        thread.update_session_info(
            acp_v2::SessionInfoUpdate::new().updated_at("2026-03-04T05:06:07+02:30"),
            cx,
        );
        assert_eq!(thread.title(), Some("Helping with Rust question".into()));
        assert!(thread.session_info().updated_at.is_some());
        assert_eq!(thread.session_info().meta, None);
    });
    cx.run_until_parked();
    assert_eq!(*observer_notifications.borrow(), 1);
    assert_eq!(*title_updated_events.borrow(), 2);

    thread.update(cx, |thread, cx| {
        thread.update_session_info(
            acp_v2::SessionInfoUpdate::new().meta(acp_v2::Meta::from_iter([(
                "session".into(),
                serde_json::json!({"value": []}),
            )])),
            cx,
        );
        assert_eq!(thread.title(), Some("Helping with Rust question".into()));
        assert_eq!(
            thread.session_info().meta,
            Some(acp_v2::Meta::from_iter([(
                "session".into(),
                serde_json::json!({"value": []}),
            )]))
        );
    });
    cx.run_until_parked();
    assert_eq!(*observer_notifications.borrow(), 2);
    assert_eq!(*title_updated_events.borrow(), 2);

    thread.update(cx, |thread, cx| {
        thread.set_provisional_title("Hidden provisional title".into(), cx);
        thread.update_session_info(
            acp_v2::SessionInfoUpdate::new().title("Helping with Rust question"),
            cx,
        );
        assert!(!thread.has_provisional_title());
    });
    assert_eq!(*title_updated_events.borrow(), 4);

    thread.update(cx, |thread, cx| {
        thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(None::<String>), cx);
        assert_eq!(thread.title(), None);
        assert_eq!(thread.session_info().title, None);
        assert!(thread.session_info().updated_at.is_some());
        assert!(thread.session_info().meta.is_some());
    });
    assert_eq!(*title_updated_events.borrow(), 5);

    thread.update(cx, |thread, cx| {
        thread.update_session_info(
            acp_v2::SessionInfoUpdate::new()
                .title(None::<String>)
                .updated_at(None::<String>)
                .meta(None::<acp_v2::Meta>),
            cx,
        );
        assert_eq!(thread.session_info().updated_at, None);
        assert_eq!(thread.session_info().meta, None);
    });
    assert_eq!(*title_updated_events.borrow(), 5);

    thread.update(cx, |thread, cx| {
        thread.set_provisional_title("Visible provisional title".into(), cx);
        thread.update_session_info(acp_v2::SessionInfoUpdate::new(), cx);
        assert_eq!(thread.title(), Some("Visible provisional title".into()));
        thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(None::<String>), cx);
        assert_eq!(thread.title(), None);
        assert!(!thread.has_provisional_title());
    });
    assert_eq!(*title_updated_events.borrow(), 7);

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::SessionInfoUpdate(
                    acp_v1::SessionInfoUpdate::new()
                        .title("Legacy title")
                        .meta(acp_v1::Meta::new()),
                ),
                cx,
            )
            .expect("legacy title patch");
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::SessionInfoUpdate(acp_v1::SessionInfoUpdate::new()),
                cx,
            )
            .expect("omitted legacy patch");
        assert_eq!(thread.title(), Some("Legacy title".into()));
        assert_eq!(thread.session_info().meta, Some(acp_v2::Meta::new()));
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::SessionInfoUpdate(
                    acp_v1::SessionInfoUpdate::new().title(None::<String>),
                ),
                cx,
            )
            .expect("legacy title clear");
        assert_eq!(thread.title(), None);
        assert_eq!(thread.session_info().meta, Some(acp_v2::Meta::new()));
    });
    assert_eq!(*title_updated_events.borrow(), 9);

    assert!(
        connection.set_title_calls.borrow().is_empty(),
        "session info title update should not propagate back to the connection"
    );
}
