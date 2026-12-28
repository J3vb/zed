use super::*;

#[gpui::test]
async fn test_manually_editing_title_updates_acp_thread_title(cx: &mut TestAppContext) {
    use agent_client_protocol::schema::MaybeUndefined;

    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let active = active_thread(&conversation_view, cx);
    let title_editor = cx.read(|cx| active.read(cx).title_editor.clone());
    let thread = cx.read(|cx| active.read(cx).thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let thread_id = conversation_view.read_with(cx, |view, _cx| view.thread_id);
    let assert_title =
        |title: Option<&str>, title_override: Option<&str>, cx: &VisualTestContext| {
            let display_title = title_override.or(title).unwrap_or(DEFAULT_THREAD_TITLE);
            title_editor.read_with(cx, |editor, cx| {
                assert_eq!(editor.text(cx), display_title);
            });
            thread.read_with(cx, |thread, _cx| {
                assert_eq!(thread.title().as_deref(), title);
            });
            cx.read(|cx| {
                let store = ThreadMetadataStore::global(cx);
                let metadata = store
                    .read(cx)
                    .entry(thread_id)
                    .expect("RootThreadUpdated should save the thread metadata");
                assert_eq!(metadata.title.as_deref(), title);
                assert_eq!(metadata.title_override.as_deref(), title_override);
                assert_eq!(metadata.display_title().as_ref(), display_title);
                let session_info = acp_thread::AgentSessionInfo::from(metadata);
                assert_eq!(session_info.title.as_deref(), title_override.or(title));
            });
        };

    cx.focus(&title_editor);
    for title in [Some("Agent Title"), Some("Replacement Title"), None] {
        thread.update(cx, |thread, cx| {
            let title = title
                .map(|title| MaybeUndefined::Value(title.into()))
                .unwrap_or(MaybeUndefined::Null);
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(title), cx);
        });
        cx.run_until_parked();
        assert_title(title, None, cx);
        assert!(connection.take_set_title_calls().is_empty());
    }

    cx.dispatch_action(editor::actions::DeleteLine);
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string(DEFAULT_THREAD_TITLE.into()));
    cx.dispatch_action(Paste);
    cx.run_until_parked();
    assert_title(None, Some(DEFAULT_THREAD_TITLE), cx);
    assert!(connection.take_set_title_calls().is_empty());
    cx.focus(&conversation_view);
    cx.run_until_parked();
    assert_title(Some(DEFAULT_THREAD_TITLE), None, cx);
    assert_eq!(
        connection.take_set_title_calls(),
        vec![(session_id.clone(), DEFAULT_THREAD_TITLE.into())]
    );
    for title in [Some("Agent replacement after chosen default"), None] {
        thread.update(cx, |thread, cx| {
            let title = title
                .map(|title| MaybeUndefined::Value(title.into()))
                .unwrap_or(MaybeUndefined::Null);
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(title), cx);
        });
        cx.run_until_parked();
        assert_title(title, None, cx);
        assert!(connection.take_set_title_calls().is_empty());
    }

    thread.update(cx, |thread, cx| {
        thread.update_session_info(
            acp_v2::SessionInfoUpdate::new().title("Agent title to keep"),
            cx,
        );
    });
    cx.run_until_parked();
    assert_title(Some("Agent title to keep"), None, cx);
    assert!(connection.take_set_title_calls().is_empty());
    cx.focus(&title_editor);
    cx.dispatch_action(editor::actions::DeleteLine);
    cx.run_until_parked();
    cx.write_to_clipboard(ClipboardItem::new_string("Agent title to keep".into()));
    cx.dispatch_action(Paste);
    cx.run_until_parked();
    assert_title(Some("Agent title to keep"), Some("Agent title to keep"), cx);
    assert!(connection.take_set_title_calls().is_empty());
    cx.focus(&conversation_view);
    cx.run_until_parked();
    assert_eq!(
        connection.take_set_title_calls(),
        vec![(session_id.clone(), "Agent title to keep".into())]
    );
    for title in [Some("Agent replacement after explicit choice"), None] {
        thread.update(cx, |thread, cx| {
            let title = title
                .map(|title| MaybeUndefined::Value(title.into()))
                .unwrap_or(MaybeUndefined::Null);
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(title), cx);
        });
        cx.run_until_parked();
        assert_title(title, None, cx);
        assert!(connection.take_set_title_calls().is_empty());
    }

    title_editor.read_with(cx, |editor, cx| {
        assert!(!editor.read_only(cx));
    });

    cx.focus(&conversation_view);
    cx.focus(&title_editor);

    cx.dispatch_action(editor::actions::DeleteLine);
    cx.simulate_input("My  Custom Title");

    cx.run_until_parked();

    assert_title(None, Some("My  Custom Title"), cx);
    assert!(connection.take_set_title_calls().is_empty());
    let response = connection.defer_next_title_response();
    cx.focus(&conversation_view);
    cx.run_until_parked();
    assert_eq!(
        connection.take_set_title_calls(),
        vec![(session_id, "My  Custom Title".into())]
    );
    response
        .send(Ok("My Custom Title".into()))
        .expect("reply to rename");
    cx.run_until_parked();
    assert_title(Some("My Custom Title"), None, cx);

    cx.focus(&conversation_view);
    for title in [Some("Renamed in another client"), None] {
        thread.update(cx, |thread, cx| {
            let title = title
                .map(|title| MaybeUndefined::Value(title.into()))
                .unwrap_or(MaybeUndefined::Null);
            thread.update_session_info(acp_v2::SessionInfoUpdate::new().title(title), cx);
        });
        cx.run_until_parked();
        assert_title(title, None, cx);
        assert!(connection.take_set_title_calls().is_empty());
    }
}

#[gpui::test]
async fn test_empty_title_edit_restores_local_title(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);
    let title_editor =
        active_thread(&conversation_view, cx).read_with(cx, |view, _| view.title_editor.clone());
    let thread_id = conversation_view.read_with(cx, |view, _| view.thread_id);
    let store = cx.read(ThreadMetadataStore::global);
    store.update(cx, |store, cx| {
        store.set_title_override(thread_id, "Previous local title".into(), cx);
    });
    cx.run_until_parked();

    cx.focus(&title_editor);
    cx.dispatch_action(editor::actions::SelectAll);
    cx.simulate_input("ab");
    cx.dispatch_action(editor::actions::Backspace);
    cx.run_until_parked();
    cx.dispatch_action(editor::actions::Backspace);
    cx.run_until_parked();
    assert_eq!(title_editor.read_with(cx, |editor, cx| editor.text(cx)), "");
    cx.focus(&conversation_view);
    cx.run_until_parked();

    assert!(connection.take_set_title_calls().is_empty());
    assert_eq!(
        title_editor.read_with(cx, |editor, cx| editor.text(cx)),
        "Previous local title"
    );
    store.read_with(cx, |store, _| {
        assert_eq!(
            store.entry(thread_id).unwrap().title_override.as_deref(),
            Some("Previous local title")
        );
    });

    let response = connection.defer_next_title_response();
    cx.focus(&title_editor);
    cx.dispatch_action(editor::actions::SelectAll);
    cx.simulate_input("First  title");
    cx.focus(&conversation_view);
    cx.run_until_parked();
    let calls = connection.take_set_title_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].1, "First  title");

    cx.focus(&title_editor);
    cx.dispatch_action(editor::actions::SelectAll);
    cx.simulate_input("Second");
    cx.dispatch_action(editor::actions::DeleteLine);
    cx.run_until_parked();
    response
        .send(Ok("First title".into()))
        .expect("finish the earlier rename");
    cx.run_until_parked();
    assert_eq!(title_editor.read_with(cx, |editor, cx| editor.text(cx)), "");
    cx.focus(&conversation_view);
    cx.run_until_parked();
    assert!(connection.take_set_title_calls().is_empty());
    assert_eq!(
        title_editor.read_with(cx, |editor, cx| editor.text(cx)),
        "First title"
    );
    store.read_with(cx, |store, _| {
        let metadata = store.entry(thread_id).unwrap();
        assert_eq!(metadata.title.as_deref(), Some("First title"));
        assert!(metadata.title_override.is_none());
    });
}
