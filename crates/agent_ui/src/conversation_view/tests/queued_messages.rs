use super::*;

#[gpui::test]
async fn test_move_queued_message_to_empty_main_editor(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    // Add a plain-text message to the queue directly.
    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued message".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
        // Main editor must be empty for this path — it is by default, but
        // assert to make the precondition explicit.
        assert!(thread.message_editor.read(cx).is_empty(cx));
        let id = thread.message_queue.first_id().unwrap();
        thread.move_queued_message_to_main_editor(id, None, None, window, cx);
    });

    cx.run_until_parked();

    // Queue should now be empty.
    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 0, "Queue should be empty after move");

    // Main editor should contain the queued message text.
    let text = message_editor(&conversation_view, cx).update(cx, |editor, cx| editor.text(cx));
    assert_eq!(
        text, "queued message",
        "Main editor should contain the moved queued message"
    );
}

#[gpui::test]
async fn test_move_queued_message_to_non_empty_main_editor(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    // Seed the main editor with existing content.
    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_message(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "existing content".to_string(),
            ))],
            window,
            cx,
        );
    });

    // Add a plain-text message to the queue.
    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued message".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
        let id = thread.message_queue.first_id().unwrap();
        thread.move_queued_message_to_main_editor(id, None, None, window, cx);
    });

    cx.run_until_parked();

    // Queue should now be empty.
    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 0, "Queue should be empty after move");

    // Main editor should contain existing content + separator + queued content.
    let text = message_editor(&conversation_view, cx).update(cx, |editor, cx| editor.text(cx));
    assert_eq!(
        text, "existing content\n\nqueued message",
        "Main editor should have existing content and queued message separated by two newlines"
    );
}

#[gpui::test]
async fn test_move_up_in_empty_editor_restores_last_queued_message(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "first queued".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "second queued".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
    });
    cx.run_until_parked();

    let editor = message_editor(&conversation_view, cx);
    cx.focus(&editor);

    editor.update_in(cx, |_editor, window, cx| {
        window.dispatch_action(Box::new(zed_actions::editor::MoveUp), cx);
    });
    cx.run_until_parked();

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(
        queue_len, 1,
        "Up arrow should pull the last queued message out of the queue"
    );
    let text = editor.update(cx, |editor, cx| editor.text(cx));
    assert_eq!(
        text, "second queued",
        "Main editor should contain the last queued message"
    );

    // With a non-empty editor, another MoveUp must not consume the queue.
    editor.update_in(cx, |_editor, window, cx| {
        window.dispatch_action(Box::new(zed_actions::editor::MoveUp), cx);
    });
    cx.run_until_parked();

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 1, "Queue should be untouched");
    let text = editor.update(cx, |editor, cx| editor.text(cx));
    assert_eq!(text, "second queued");
}

#[gpui::test]
async fn test_paste_text_into_queued_message_promotes_to_main_editor(cx: &mut TestAppContext) {
    init_test(cx);

    let (conversation_view, cx) = paste_into_queued_message(
        cx,
        ClipboardItem::new_string("PASTED".to_string()),
        watch::Receiver::constant(
            acp_v2::PromptCapabilities::new().image(acp_v2::PromptImageCapabilities::new()),
        ),
    )
    .await;

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 0);

    let text = message_editor(&conversation_view, cx).update(cx, |editor, cx| editor.text(cx));
    assert_eq!(text, "queued PASTEDmessage");
}

#[gpui::test]
async fn test_paste_image_into_queued_message_promotes_to_main_editor(cx: &mut TestAppContext) {
    init_test(cx);

    use base64::Engine as _;
    use std::io::Write as _;
    let png_bytes = base64::prelude::BASE64_STANDARD
            .decode("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==")
            .unwrap();
    let mut image_file = tempfile::Builder::new().suffix(".png").tempfile().unwrap();
    image_file.write_all(&png_bytes).unwrap();

    let initial_capabilities: acp_v2::PromptCapabilities = serde_json::from_value(json!({
        "image": {},
        "audio": {},
        "embeddedContext": {},
        "_meta": { "initial": ["preserved"] }
    }))
    .expect("valid advertised prompt capabilities");
    let (mut capabilities_sender, capabilities_receiver) =
        watch::channel(initial_capabilities.clone());
    let image_clipboard = ClipboardItem {
        entries: vec![gpui::ClipboardEntry::ExternalPaths(gpui::ExternalPaths(
            vec![image_file.path().to_path_buf()].into(),
        ))],
    };
    let (conversation_view, cx) =
        paste_into_queued_message(cx, image_clipboard.clone(), capabilities_receiver).await;

    let queue_len = active_thread(&conversation_view, cx)
        .read_with(cx, |thread, _cx| thread.message_queue.len());
    assert_eq!(queue_len, 0);

    let text = message_editor(&conversation_view, cx).update(cx, |editor, cx| editor.text(cx));
    let image_name = image_file.path().file_name().unwrap().to_string_lossy();
    let expected_uri = acp_thread::MentionUri::PastedImage {
        name: image_name.to_string(),
    }
    .to_uri()
    .to_string();
    assert_eq!(
        text,
        format!("queued [@{image_name}]({expected_uri}) message"),
    );

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.read_with(cx, |view, cx| {
        let capabilities = view.session_capabilities.read();
        assert!(capabilities.supports_images());
        assert!(capabilities.supports_embedded_context());
        assert_eq!(capabilities.prompt_capabilities(), &initial_capabilities);
        assert_eq!(
            view.thread.read(cx).prompt_capabilities(),
            &initial_capabilities
        );
    });

    let replacement_payload = json!({
        "image": { "_meta": { "image": ["opaque", 1] } },
        "audio": { "_meta": { "audio": { "opaque": true } } },
        "embeddedContext": { "_meta": { "context": ["opaque", null] } },
        "_meta": { "replacement": { "opaque": [false, 2] } }
    });
    let replacement: acp_v2::PromptCapabilities =
        serde_json::from_value(replacement_payload.clone())
            .expect("valid replacement prompt capabilities");
    capabilities_sender
        .send(replacement)
        .expect("thread is observing prompt capabilities");
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        let capabilities = view.session_capabilities.read();
        assert!(capabilities.supports_images());
        assert!(capabilities.supports_embedded_context());
        assert_eq!(
            serde_json::to_value(capabilities.prompt_capabilities())
                .expect("serialize retained prompt capabilities"),
            replacement_payload
        );
        assert_eq!(
            capabilities.prompt_capabilities(),
            view.thread.read(cx).prompt_capabilities()
        );
    });

    let disabled_capabilities: acp_v2::PromptCapabilities = serde_json::from_value(json!({
        "image": null,
        "audio": null,
        "embeddedContext": null,
        "_meta": { "disabled": ["preserved"] }
    }))
    .expect("valid unadvertised prompt capabilities");
    capabilities_sender
        .send(disabled_capabilities.clone())
        .expect("thread is still observing prompt capabilities");
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        let capabilities = view.session_capabilities.read();
        assert!(!capabilities.supports_images());
        assert!(!capabilities.supports_embedded_context());
        assert_eq!(capabilities.prompt_capabilities(), &disabled_capabilities);
        assert_eq!(
            view.thread.read(cx).prompt_capabilities(),
            &disabled_capabilities
        );
    });

    let editor = message_editor(&conversation_view, cx);
    cx.write_to_clipboard(image_clipboard);
    editor.update_in(cx, |editor, window, cx| {
        editor.clear(window, cx);
        editor.paste(&Paste, window, cx);
    });
    cx.run_until_parked();
    editor.read_with(cx, |editor, cx| {
        assert!(
            editor.is_empty(cx),
            "disabled image support must prevent paste"
        );
    });
}

async fn paste_into_queued_message(
    cx: &mut TestAppContext,
    clipboard: ClipboardItem,
    prompt_capabilities: watch::Receiver<acp_v2::PromptCapabilities>,
) -> (Entity<ConversationView>, &mut VisualTestContext) {
    let connection = StubAgentConnection::new().with_prompt_capabilities(prompt_capabilities);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    active_thread(&conversation_view, cx).update_in(cx, |thread, window, cx| {
        thread.add_to_queue(
            vec![acp_v2::ContentBlock::Text(acp_v2::TextContent::new(
                "queued message".to_string(),
            ))],
            vec![],
            window,
            cx,
        );
    });
    conversation_view.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();

    let queued_editor = active_thread(&conversation_view, cx).read_with(cx, |thread, _cx| {
        thread
            .message_queue
            .first()
            .map(|entry| entry.editor.clone())
            .expect("queued message editor not created")
    });

    cx.write_to_clipboard(clipboard);

    queued_editor.update_in(cx, |message_editor, window, cx| {
        message_editor.editor().update(cx, |editor, cx| {
            editor.change_selections(SelectionEffects::no_scroll(), window, cx, |selections| {
                selections.select_ranges([MultiBufferOffset(7)..MultiBufferOffset(7)]);
            });
        });
        message_editor.paste(&Paste, window, cx);
    });
    cx.run_until_parked();

    (conversation_view, cx)
}
