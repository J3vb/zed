use super::*;

/// Past user-message hits must be painted on the inner `Editor`.
#[gpui::test]
async fn test_thread_search_highlights_user_message_editor(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("Sure, I can help with that.".into()),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.send_raw("Where do I find a kumquat?", cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();

    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread_search_bar should be set after toggle_search");
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("kumquat", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    let match_count = bar.read_with(cx, |bar, _| bar.match_count());
    assert_eq!(
        match_count, 1,
        "expected exactly one match for 'kumquat' (in the user message)",
    );

    let user_message_editor = thread_view.read_with(cx, |view, cx| {
        view.entry_view_state
            .read(cx)
            .entry(0)
            .and_then(|entry| entry.message_editor())
            .map(|message_editor| message_editor.read(cx).editor().clone())
            .expect("entry 0 should be a user message with a message editor")
    });
    let has_highlight = user_message_editor.read_with(cx, |editor, _cx| {
        editor.has_background_highlights(editor::HighlightKey::BufferSearchHighlights)
    });
    assert!(
        has_highlight,
        "user message editor should carry BufferSearchHighlights after the bar's matcher ran",
    );

    bar.update(cx, |bar, cx| bar.clear_highlights(cx));
    cx.run_until_parked();
    let has_highlight_after_clear = user_message_editor.read_with(cx, |editor, _cx| {
        editor.has_background_highlights(editor::HighlightKey::BufferSearchHighlights)
    });
    assert!(
        !has_highlight_after_clear,
        "clear_highlights should remove the editor-backed highlights",
    );
}

/// `editor::Cancel` should dismiss thread search before reaching workspace handlers.
#[gpui::test]
async fn test_thread_search_editor_cancel_dismisses_bar(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(StubAgentConnection::new()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();

    let visible_before = thread_view.read_with(cx, |view, _| view.thread_search_visible);
    assert!(
        visible_before,
        "search bar should be visible after toggle_search"
    );

    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("bar should be set");
    let query_focus = bar.read_with(cx, |bar, cx| bar.query_editor.focus_handle(cx));
    cx.update(|window, cx| {
        window.focus(&query_focus, cx);
    });
    cx.run_until_parked();

    conversation_view.update_in(cx, |_, window, cx| {
        window.dispatch_action(editor::actions::Cancel.boxed_clone(), cx);
    });
    cx.run_until_parked();

    let visible_after = thread_view.read_with(cx, |view, _| view.thread_search_visible);
    assert!(
        !visible_after,
        "editor::Cancel should have dismissed the bar before reaching the workspace",
    );
}

/// JetBrains keymaps route Shift+Enter through `editor::NewlineBelow`.
#[gpui::test]
async fn test_thread_search_shift_enter_navigates_with_jetbrains_keymap(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        // Load both the default binding and the conflicting base keymap.
        search::init(cx);

        let mut default_bindings = settings::KeymapFile::load_asset_allow_partial_failure(
            "keymaps/default-linux.json",
            cx,
        )
        .unwrap();
        for binding in &mut default_bindings {
            binding.set_meta(settings::KeybindSource::Default.meta());
        }
        cx.bind_keys(default_bindings);

        let mut jetbrains_bindings = settings::KeymapFile::load_asset_allow_partial_failure(
            "keymaps/linux/jetbrains.json",
            cx,
        )
        .unwrap();
        for binding in &mut jetbrains_bindings {
            binding.set_meta(settings::KeybindSource::Base.meta());
        }
        cx.bind_keys(jetbrains_bindings);
    });

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new(
            "Banana banana banana, multiple banana mentions in this reply.".into(),
        ),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Need banana help", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();

    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread_search_bar should be set after toggle_search");

    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("banana", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    let initial_count = bar.read_with(cx, |bar, _| bar.match_count());
    assert!(
        initial_count >= 2,
        "test precondition: need ≥2 matches across the thread, got {}",
        initial_count,
    );
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.active_match_index()),
        Some(0),
        "first match should be active after the bar populates its match list",
    );

    let query_focus = bar.read_with(cx, |bar, cx| bar.query_editor.focus_handle(cx));
    cx.update(|window, cx| {
        window.focus(&query_focus, cx);
    });
    cx.run_until_parked();
    cx.update(|window, cx| {
        assert!(
            query_focus.contains_focused(window, cx),
            "query editor must be focused before simulating shift-enter",
        );
    });

    cx.simulate_keystrokes("shift-enter");
    cx.run_until_parked();

    let query_text_after = bar.read_with(cx, |bar, cx| bar.query_editor.read(cx).text(cx));
    assert!(
        !query_text_after.contains('\n'),
        "shift-enter must not insert a newline into the query buffer; got {:?}",
        query_text_after,
    );

    let active_after = bar.read_with(cx, |bar, _| bar.active_match_index());
    assert_eq!(
        active_after,
        Some(initial_count - 1),
        "shift-enter should have wrapped active match from 0 to {} (got {:?})",
        initial_count - 1,
        active_after,
    );
}

/// `f3`/`shift-f3` are bound in the broad `AcpThread` context (like buffer
/// search's pane-level `cmd-g`), so they must navigate matches even when
/// focus is outside the search bar.
#[gpui::test]
async fn test_thread_search_navigates_from_outside_search_bar(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        search::init(cx);
        let mut default_bindings = settings::KeymapFile::load_asset_allow_partial_failure(
            "keymaps/default-linux.json",
            cx,
        )
        .unwrap();
        for binding in &mut default_bindings {
            binding.set_meta(settings::KeybindSource::Default.meta());
        }
        cx.bind_keys(default_bindings);
    });

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new(
            "Banana banana banana, multiple banana mentions in this reply.".into(),
        ),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Need banana help", cx))
        .await
        .unwrap();
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();

    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread_search_bar should be set after toggle_search");
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("banana", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    let initial_count = bar.read_with(cx, |bar, _| bar.match_count());
    assert!(
        initial_count >= 2,
        "test precondition: need ≥ 2 matches, got {}",
        initial_count,
    );
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.active_match_index()),
        Some(0)
    );

    // Move focus out of the search bar, back into the thread view itself.
    let thread_focus = thread_view.read_with(cx, |view, cx| view.focus_handle(cx));
    cx.update(|window, cx| window.focus(&thread_focus, cx));
    cx.run_until_parked();
    cx.update(|window, cx| {
        let bar_focused = bar.read_with(cx, |bar, cx| {
            bar.query_editor
                .focus_handle(cx)
                .contains_focused(window, cx)
        });
        assert!(!bar_focused, "search bar must not be focused for this test");
    });

    cx.simulate_keystrokes("f3");
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.active_match_index()),
        Some(1),
        "f3 from outside the bar should advance to the next match",
    );

    cx.simulate_keystrokes("shift-f3");
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.active_match_index()),
        Some(0),
        "shift-f3 from outside the bar should return to the previous match",
    );
}
