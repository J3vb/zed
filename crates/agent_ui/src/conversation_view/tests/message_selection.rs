use super::*;

#[gpui::test]
async fn test_empty_assistant_text_followed_by_image_is_rendered(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new("".into())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(png_image())),
    ]);
    let (_conversation_view, cx) =
        setup_full_size_conversation_and_send(connection, "Show an image", cx).await;

    let image_bounds = cx
        .debug_bounds("agent-output-image")
        .expect("image-only output must not be hidden as a blank assistant message");
    assert!(
        image_bounds.size.width > px(0.) && image_bounds.size.height > px(0.),
        "decoded image must occupy nonzero rendered bounds, got {image_bounds:?}",
    );
}

#[gpui::test]
async fn test_mixed_assistant_content_search_and_copy_preserve_order(cx: &mut TestAppContext) {
    init_test(cx);

    let image = png_image();
    let resource = acp_v1::ContentBlock::Resource(acp_v1::EmbeddedResource::new(
        acp_v1::EmbeddedResourceResource::TextResourceContents(
            acp_v1::TextResourceContents::new(
                "Resource needle follows the image.",
                "memory://ordered",
            )
            .mime_type("text/markdown".to_string()),
        ),
    ));
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk::new(
            "Private needle must not be copied.".into(),
        )),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
            "Before needle.".into(),
        )),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(image.clone())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new("After needle.".into())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(image)),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(resource)),
    ]);

    let (conversation_view, cx) =
        setup_full_size_conversation_and_send(connection, "Show mixed content", cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let first_image_bounds = cx
        .debug_bounds("message-content-1-1-1")
        .expect("first mixed-content image should be rendered");
    let second_image_bounds = cx
        .debug_bounds("message-content-1-1-3")
        .expect("second mixed-content image should be rendered");
    for image_bounds in [first_image_bounds, second_image_bounds] {
        assert!(
            image_bounds.size.width > px(0.) && image_bounds.size.height > px(0.),
            "each decoded image must occupy nonzero rendered bounds, got {image_bounds:?}",
        );
    }
    assert!(
        first_image_bounds.origin.y < second_image_bounds.origin.y,
        "images must remain visible in content order: first {first_image_bounds:?}, second {second_image_bounds:?}",
    );

    let markdowns = thread.read_with(cx, |thread, _| {
        let message = thread
            .entries()
            .iter()
            .find_map(|entry| match entry {
                AgentThreadEntry::AssistantMessage(message) => Some(message),
                _ => None,
            })
            .expect("assistant message should exist");
        message
            .chunks
            .iter()
            .flat_map(|chunk| match chunk {
                AssistantMessageChunk::Message { block, .. }
                | AssistantMessageChunk::Thought { block, .. } => block.markdowns(),
            })
            .cloned()
            .collect::<Vec<_>>()
    });

    let first_text_bounds = cx
        .debug_bounds("message-content-1-1-0")
        .expect("first text content");
    cx.simulate_mouse_down(
        first_text_bounds.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        first_text_bounds.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    let copy_response = cx
        .debug_bounds("MENU_ITEM-Copy This Agent Response")
        .expect("Copy This Agent Response");
    cx.simulate_click(copy_response.center(), gpui::Modifiers::default());
    let copied = cx
        .update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()))
        .expect("assistant response should be copied");
    assert_eq!(
        copied,
        "Before needle.\n\n`Image`\n\nAfter needle.\n\n`Image`\n\nResource needle follows the image."
    );
    assert!(!copied.contains("Private needle"));

    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    let search_bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("thread search should be open");
    search_bar.update_in(cx, |search_bar, window, cx| {
        search_bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("needle", window, cx);
        });
        search_bar.update_matches(window, cx);
    });
    cx.run_until_parked();

    assert_eq!(search_bar.read_with(cx, |bar, _| bar.match_count()), 3);
    for (source, should_be_highlighted) in [
        ("Private needle must not be copied.", false),
        ("Before needle.", true),
        ("After needle.", true),
        ("Resource needle follows the image.", true),
    ] {
        let markdown = markdowns
            .iter()
            .find(|markdown| markdown.read_with(cx, |markdown, _| markdown.source() == source))
            .unwrap_or_else(|| panic!("Markdown entity for {source:?} should exist"));
        assert_eq!(
            markdown.read_with(cx, |markdown, _| !markdown.search_highlights().is_empty()),
            should_be_highlighted,
            "unexpected search highlights for {source:?}",
        );
    }
}

#[gpui::test]
async fn test_message_context_menu_uses_clicked_content(cx: &mut TestAppContext) {
    init_test(cx);
    let acp_v1::ContentBlock::Image(image) = png_image() else {
        panic!("expected image fixture");
    };
    let linked_image = format!(
        "[![second](data:{};base64,{})](https://two.example/)",
        image.mime_type, image.data,
    );
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
            "[first](https://one.example/)".into(),
        )),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(png_image())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(linked_image.into())),
    ]);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Show links", cx))
        .await
        .expect("link prompt");
    cx.run_until_parked();

    for (selector, offset, expected) in [
        (
            "message-content-1-0-0",
            point(px(12.), px(8.)),
            "https://one.example/",
        ),
        (
            "message-content-1-0-2",
            point(px(0.5), px(0.5)),
            "https://two.example/",
        ),
    ] {
        let bounds = cx.debug_bounds(selector).expect("content leaf");
        let position = bounds.origin + offset;
        cx.simulate_mouse_down(
            position,
            gpui::MouseButton::Right,
            gpui::Modifiers::default(),
        );
        cx.simulate_mouse_up(
            position,
            gpui::MouseButton::Right,
            gpui::Modifiers::default(),
        );
        let copy = cx.debug_bounds("MENU_ITEM-Copy Link").expect("Copy Link");
        cx.simulate_click(copy.center(), gpui::Modifiers::default());
        let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
        assert_eq!(copied.as_deref(), Some(expected));
    }

    let image = cx
        .debug_bounds("message-content-1-0-1")
        .expect("image leaf");
    cx.simulate_mouse_down(
        image.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    cx.simulate_mouse_up(
        image.center(),
        gpui::MouseButton::Right,
        gpui::Modifiers::default(),
    );
    assert!(cx.debug_bounds("MENU_ITEM-Copy Link").is_none());
    assert!(
        cx.debug_bounds("MENU_ITEM-Copy This Agent Response")
            .is_some()
    );
}

#[gpui::test]
async fn test_thinking_preview_copies_selected_content(cx: &mut TestAppContext) {
    init_test(cx);
    cx.update(|cx| {
        cx.update_global::<SettingsStore, _>(|store, cx| {
            store
                .set_user_settings(r#"{ "agent": { "thinking_display": "preview" } }"#, cx)
                .expect("thinking preview settings");
        });
    });

    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentThoughtChunk(
        acp_v1::ContentChunk::new("**first**".into()),
    )]);
    let (conversation_view, cx) =
        setup_full_size_conversation_and_send(connection, "Think first", cx).await;
    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, cx| {
            state.auto_expand_streaming_thought(view.thread.read(cx), cx);
        });
        cx.notify();
    });
    cx.run_until_parked();

    for is_constrained in [true, false] {
        if !is_constrained {
            thread_view.update(cx, |view, cx| {
                view.entry_view_state.update(cx, |state, cx| {
                    state.toggle_thinking_block_expansion((1, 0), cx);
                });
                cx.notify();
            });
            cx.run_until_parked();
        }
        thread_view.read_with(cx, |view, cx| {
            assert_eq!(
                view.entry_view_state
                    .read(cx)
                    .thinking_block_state((1, 0), cx),
                (true, is_constrained),
            );
        });

        for (menu_item, expected) in [
            ("MENU_ITEM-Copy", "first"),
            ("MENU_ITEM-Copy as Markdown", "**first**"),
        ] {
            let bounds = cx
                .debug_bounds("message-content-1-0-0")
                .expect("thinking content");
            let position = bounds.origin + point(px(12.), bounds.size.height / 2.);
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                button: gpui::MouseButton::Left,
                modifiers: gpui::Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            });
            cx.simulate_mouse_up(
                position,
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            cx.simulate_mouse_down(
                position,
                gpui::MouseButton::Right,
                gpui::Modifiers::default(),
            );
            cx.simulate_mouse_up(
                position,
                gpui::MouseButton::Right,
                gpui::Modifiers::default(),
            );
            let copy = cx
                .debug_bounds(menu_item)
                .expect("thinking selection copy command");
            cx.simulate_click(copy.center(), gpui::Modifiers::default());
            let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
            assert_eq!(copied.as_deref(), Some(expected));
        }
    }
}

#[gpui::test]
async fn test_message_context_menu_copies_selected_content(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new("**first**".into())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(png_image())),
        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new("*second*".into())),
    ]);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| thread.send_raw("Show text", cx))
        .await
        .expect("text prompt");
    cx.run_until_parked();

    for (selector, plain, markdown) in [
        ("message-content-1-0-0", "first", "**first**"),
        ("message-content-1-0-2", "second", "*second*"),
    ] {
        for (menu_item, expected) in [
            ("MENU_ITEM-Copy", plain),
            ("MENU_ITEM-Copy as Markdown", markdown),
        ] {
            let bounds = cx.debug_bounds(selector).expect("content leaf");
            let position = bounds.origin + point(px(12.), bounds.size.height / 2.);
            cx.simulate_event(gpui::MouseDownEvent {
                position,
                button: gpui::MouseButton::Left,
                modifiers: gpui::Modifiers::default(),
                click_count: 2,
                first_mouse: false,
            });
            cx.simulate_mouse_up(
                position,
                gpui::MouseButton::Left,
                gpui::Modifiers::default(),
            );
            cx.simulate_mouse_down(
                position,
                gpui::MouseButton::Right,
                gpui::Modifiers::default(),
            );
            cx.simulate_mouse_up(
                position,
                gpui::MouseButton::Right,
                gpui::Modifiers::default(),
            );
            let copy = cx.debug_bounds(menu_item).expect("selection copy command");
            cx.simulate_click(copy.center(), gpui::Modifiers::default());
            let copied = cx.update(|_, cx| cx.read_from_clipboard().and_then(|item| item.text()));
            assert_eq!(copied.as_deref(), Some(expected));
        }
    }
}
