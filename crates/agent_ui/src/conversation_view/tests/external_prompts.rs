use super::*;

#[gpui::test]
async fn test_external_source_prompt_requires_manual_send(cx: &mut TestAppContext) {
    init_test(cx);

    let Some(prompt) = crate::ExternalSourcePrompt::new("Write me a script") else {
        panic!("expected prompt from external source to sanitize successfully");
    };
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::default_response(),
        prompt.into(),
        cx,
    )
    .await;

    active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
        assert!(view.show_external_source_prompt_warning);
        assert_eq!(view.thread.read(cx).entries().len(), 0);
        assert_eq!(view.message_editor.read(cx).text(cx), "Write me a script");
    });
}

#[gpui::test]
async fn test_external_source_prompt_warning_clears_after_send(cx: &mut TestAppContext) {
    init_test(cx);

    let Some(prompt) = crate::ExternalSourcePrompt::new("Write me a script") else {
        panic!("expected prompt from external source to sanitize successfully");
    };
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::default_response(),
        prompt.into(),
        cx,
    )
    .await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    cx.run_until_parked();

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    active_thread(&conversation_view, cx).read_with(cx, |view, cx| {
        assert!(!view.show_external_source_prompt_warning);
        assert!(!view.external_source_prompt_needs_review);
        assert_eq!(view.message_editor.read(cx).text(cx), "");
        assert_eq!(view.thread.read(cx).entries().len(), 2);
    });
}

#[gpui::test]
async fn test_chat_with_follow_waits_for_external_source_prompt_review(cx: &mut TestAppContext) {
    init_test(cx);
    let text = "Review this line.\n".repeat(500);
    let prompt = crate::ExternalSourcePrompt::new(&text).expect("non-empty prompt");
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::default_response(),
        prompt.into(),
        cx,
    )
    .await;

    add_to_workspace_with_size(conversation_view.clone(), true, cx);

    let workspace = conversation_view.read_with(cx, |view, _| view.workspace.upgrade().unwrap());
    let thread_view = active_thread(&conversation_view, cx);
    cx.focus(&message_editor(&conversation_view, cx));

    cx.dispatch_action(crate::ChatWithFollow);
    thread_view.read_with(cx, |view, cx| {
        assert!(view.external_source_prompt_needs_review);
        assert!(view.thread.read(cx).entries().is_empty());
        assert!(!workspace.read(cx).is_being_followed(CollaboratorId::Agent));
    });

    cx.dispatch_action(editor::actions::MoveToEnd);
    cx.dispatch_action(crate::ChatWithFollow);
    thread_view.read_with(cx, |view, cx| {
        assert!(!view.thread.read(cx).entries().is_empty());
        assert!(workspace.read(cx).is_being_followed(CollaboratorId::Agent));
    });
}

#[gpui::test]
async fn test_external_source_prompt_keeps_soft_wrap_until_reviewed(cx: &mut TestAppContext) {
    init_test(cx);
    let text = "Review this part of the prompt. ".repeat(300);
    let prompt = crate::ExternalSourcePrompt::new(&text).expect("non-empty prompt");
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::default_response(),
        prompt.into(),
        cx,
    )
    .await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.read_with(cx, |view, _| {
        assert!(view.external_source_prompt_needs_review)
    });

    let editor = message_editor(&conversation_view, cx)
        .read_with(cx, |message_editor, _| message_editor.editor().clone());
    cx.focus(&editor);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.soft_wrap_mode(cx)),
        editor::SoftWrap::EditorWidth
    );

    // Ensure that dispatching `ToggleSoftWrap` ends up not affecting the
    // editor's soft wrap mode.
    cx.dispatch_action(editor::actions::ToggleSoftWrap);
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.soft_wrap_mode(cx)),
        editor::SoftWrap::EditorWidth
    );

    // Since the prompt hasn't yet been reviewied, dispatching `Chat` should
    // not change whether the prompt still needs to be reviewed and should
    // not send the message.
    cx.dispatch_action(Chat);
    thread_view.read_with(cx, |view, cx| {
        assert!(view.external_source_prompt_needs_review);
        assert!(view.thread.read(cx).entries().is_empty());
    });

    // Ensure the last line in the message editor is visible so that the
    // prompt is effectively reviewed and dispatching `ToggleSoftWrap`
    // should work as normal.
    cx.dispatch_action(editor::actions::MoveToEnd);
    cx.dispatch_action(editor::actions::ToggleSoftWrap);
    assert!(!thread_view.read_with(cx, |view, _| view.external_source_prompt_needs_review));
    assert_eq!(
        editor.read_with(cx, |editor, cx| editor.soft_wrap_mode(cx)),
        editor::SoftWrap::None
    );
}

#[gpui::test]
async fn test_external_source_prompt_must_be_scrolled_to_end_before_send(cx: &mut TestAppContext) {
    init_test(cx);

    let long_prompt = (1..=500)
        .map(|line| format!("Line {line} of a long prompt."))
        .chain(["Hidden instruction at the end.".to_string()])
        .collect::<Vec<_>>()
        .join("\n");
    let Some(prompt) = crate::ExternalSourcePrompt::new(&long_prompt) else {
        panic!("expected prompt from external source to sanitize successfully");
    };
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::default_response(),
        prompt.into(),
        cx,
    )
    .await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.read_with(cx, |view, _| {
        assert!(view.external_source_prompt_needs_review);
        assert!(view._external_source_prompt_scroll_subscription.is_some());
    });

    thread_view.update_in(cx, |view, window, cx| {
        view.show_external_source_prompt_warning = false;
        view.send(window, cx);
    });
    cx.run_until_parked();

    thread_view.read_with(cx, |view, cx| {
        assert!(view.external_source_prompt_needs_review);
        assert!(view.show_external_source_prompt_warning);
        assert_eq!(view.thread.read(cx).entries().len(), 0);
        assert_eq!(view.message_editor.read(cx).text(cx), long_prompt);
    });

    let editor = message_editor(&conversation_view, cx)
        .read_with(cx, |message_editor, _| message_editor.editor().clone());
    let scroll_top_showing_last_row = editor.update(cx, |editor, cx| {
        let Some(visible_line_count) = editor.visible_line_count() else {
            panic!("expected the message editor to be laid out");
        };
        f64::from(editor.max_point(cx).row().0) + 1. - visible_line_count
    });

    editor.update_in(cx, |editor, window, cx| {
        editor.set_scroll_position(
            gpui::Point::new(0., scroll_top_showing_last_row - 1.),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, _| {
        assert!(view.external_source_prompt_needs_review);
    });

    editor.update_in(cx, |editor, window, cx| {
        editor.set_scroll_position(
            gpui::Point::new(0., scroll_top_showing_last_row),
            window,
            cx,
        );
    });
    cx.run_until_parked();

    thread_view.read_with(cx, |view, _| {
        assert!(!view.external_source_prompt_needs_review);
        assert!(view._external_source_prompt_scroll_subscription.is_none());
    });

    thread_view.update_in(cx, |view, window, cx| view.send(window, cx));
    cx.run_until_parked();

    thread_view.read_with(cx, |view, cx| {
        assert!(!view.show_external_source_prompt_warning);
        assert_eq!(view.message_editor.read(cx).text(cx), "");
        assert_eq!(view.thread.read(cx).entries().len(), 2);
    });
}
