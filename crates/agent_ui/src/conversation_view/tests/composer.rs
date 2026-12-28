use super::*;

#[gpui::test]
async fn test_unsupported_composer_draft_preserves_source_until_discard(cx: &mut TestAppContext) {
    init_test(cx);
    let source = vec![
        acp_v2::ContentBlock::Text(acp_v2::TextContent::new("protected draft").annotations(
            acp_v2::Annotations::new().audience(vec![acp_v2::Role::Other("_future".into())]),
        )),
        acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
            "_future",
            Default::default(),
        )),
    ];
    let (conversation_view, cx) = setup_conversation_view_with_initial_content(
        StubAgentServer::new(StubAgentConnection::new().with_receipt_submissions(true)),
        AgentInitialContent::ContentBlock {
            blocks: source.clone(),
            auto_submit: true,
        },
        cx,
    )
    .await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let message_editor = message_editor(&conversation_view, cx);
    let thread_id = conversation_view.read_with(cx, |view, _| view.thread_id);

    thread_view.read_with(cx, |view, cx| {
        assert!(view.message_editor.read(cx).editor().read(cx).read_only(cx));
        assert_eq!(view.thread.read(cx).draft_prompt(), Some(source.as_slice()));
        assert!(view.thread.read(cx).entries().is_empty());
    });
    message_editor.update(cx, |_, cx| cx.notify());
    cx.run_until_parked();
    conversation_view.update(cx, |view, cx| view.schedule_draft_prompt_persist(cx));
    cx.run_until_parked();
    cx.executor().advance_clock(DRAFT_PROMPT_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    assert_eq!(
        cx.update(|_, cx| crate::draft_prompt_store::read(thread_id, cx)),
        Some(source.clone()),
    );

    thread_view.update_in(cx, |view, window, cx| {
        view.send_impl(message_editor.clone(), window, cx);
    });
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(!view.is_loading_contents);
        assert!(matches!(
            &view.thread_error,
            Some(ThreadError::Other { message, .. }) if message.contains("unsupported content")
        ));
        assert_eq!(view.thread.read(cx).draft_prompt(), Some(source.as_slice()));
        assert!(view.thread.read(cx).entries().is_empty());
        assert!(view.thread.read(cx).latest_submission_id().is_none());
    });

    thread_view.update_in(cx, |view, window, cx| {
        view.thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                    cx,
                )
                .expect("independent running state");
        });
        view.add_to_queue(vec!["queued message".into()], vec![], window, cx);
        view.interrupt_and_send(window, cx);
        assert_eq!(view.thread.read(cx).status(), ThreadStatus::Generating);
        assert!(
            view.message_queue.on_generation_stopped(false).is_some(),
            "rejecting the protected draft must not pause the ongoing turn's queue"
        );
        view.thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                    cx,
                )
                .expect("independent activity finished");
        });
    });
    cx.run_until_parked();

    let discard = cx
        .debug_bounds("discard-protected-draft")
        .expect("protected draft should have an explicit discard control");
    cx.simulate_click(discard.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    cx.executor().advance_clock(DRAFT_PROMPT_PERSIST_DEBOUNCE);
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert!(!view.message_editor.read(cx).editor().read(cx).read_only(cx));
        assert!(view.message_editor.read(cx).is_empty(cx));
        assert!(view.thread.read(cx).draft_prompt().is_none());
        assert!(view.thread_error.is_none());
    });
    assert_eq!(
        cx.update(|_, cx| crate::draft_prompt_store::read(thread_id, cx)),
        None,
    );
    let (queued_id, queued_editor) = thread_view.update_in(cx, |view, window, cx| {
        view.add_to_queue(source.clone(), vec![], window, cx);
        let queued_id = view.message_queue.last_id().expect("queued source");
        assert!(!view.move_queued_message_to_main_editor(queued_id, None, None, window, cx,));
        let entry = view
            .message_queue
            .entry_by_id(queued_id)
            .expect("source retained");
        assert_eq!(entry.content, source);
        assert!(
            entry
                .editor
                .read(cx)
                .text(cx)
                .contains("Unsupported message content")
        );
        assert!(view.message_editor.read(cx).is_empty(cx));
        assert!(view.thread.read(cx).draft_prompt().is_none());
        (queued_id, entry.editor.clone())
    });
    queued_editor.update(cx, |_, cx| cx.emit(MessageEditorEvent::LostFocus));
    cx.run_until_parked();
    thread_view.read_with(cx, |view, cx| {
        assert_eq!(
            view.message_queue
                .entry_by_id(queued_id)
                .expect("queued source")
                .content,
            source
        );
        assert!(view.message_editor.read(cx).is_empty(cx));
        assert!(view.thread.read(cx).draft_prompt().is_none());
    });
}

#[gpui::test]
async fn test_agent_code_span_resolver_resolves_worktree_paths(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        util::path!("/project"),
        json!({
            "src": {
                "main.rs": ""
            },
            "README.md": ""
        }),
    )
    .await;

    let project = Project::test(fs, [Path::new(util::path!("/project"))], cx).await;
    let resolver = cx.update(|cx| AgentCodeSpanResolver::new(&project.downgrade(), cx));

    let uri = cx
        .update(|cx| resolver.try_resolve("src/main.rs:10", cx))
        .expect("expected worktree-relative file path to resolve");
    assert_eq!(
        MentionUri::parse(&uri, PathStyle::local()).unwrap(),
        MentionUri::Selection {
            abs_path: Some(PathBuf::from(util::path!("/project/src/main.rs"))),
            line_range: 9..=9,
            column: None,
        }
    );

    let uri = cx
        .update(|cx| resolver.try_resolve("src/main.rs:10:5", cx))
        .expect("expected worktree-relative file path with row and column to resolve");
    assert_eq!(
        MentionUri::parse(&uri, PathStyle::local()).unwrap(),
        MentionUri::Selection {
            abs_path: Some(PathBuf::from(util::path!("/project/src/main.rs"))),
            line_range: 9..=9,
            column: Some(4),
        }
    );

    let uri = cx
        .update(|cx| resolver.try_resolve("src/main.rs:0", cx))
        .expect("`:0` should fall back to a file mention instead of returning None");
    assert_eq!(
        MentionUri::parse(&uri, PathStyle::local()).unwrap(),
        MentionUri::File {
            abs_path: PathBuf::from(util::path!("/project/src/main.rs")),
        }
    );

    assert!(cx.update(|cx| resolver.try_resolve("String", cx)).is_none());
    assert!(
        cx.update(|cx| resolver.try_resolve("does/not/exist.rs", cx))
            .is_none()
    );
    assert!(
        cx.update(|cx| resolver.try_resolve("src/main.rs.", cx))
            .is_some()
    );

    let uri = cx
        .update(|cx| resolver.try_resolve("project/src/main.rs:10", cx))
        .expect("expected root-prefixed worktree path to resolve");
    assert_eq!(
        MentionUri::parse(&uri, PathStyle::local()).unwrap(),
        MentionUri::Selection {
            abs_path: Some(PathBuf::from(util::path!("/project/src/main.rs"))),
            line_range: 9..=9,
            column: None,
        }
    );
}

#[gpui::test]
async fn test_selection_query_after_streaming_hides_clicked_syntax(cx: &mut TestAppContext) {
    use gpui::Focusable as _;

    init_test(cx);

    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let workspace = conversation_view.read_with(cx, |view, _| view.workspace.clone());
    let editor_pane = workspace
        .update_in(cx, |workspace, window, cx| {
            let thread_pane = workspace.active_pane().clone();
            workspace.split_pane(thread_pane, workspace::SplitDirection::Right, window, cx)
        })
        .unwrap();

    message_editor(&conversation_view, cx).update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });
    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| {
        view.send(window, cx);
    });
    cx.run_until_parked();
    let thread = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let stream_text = |text: &str, cx: &mut VisualTestContext| {
        cx.update(|_, cx| {
            connection.send_update(
                session_id.clone(),
                acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(text.into())),
                cx,
            );
        });
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(1));
        cx.run_until_parked();
    };

    stream_text("См. [док](https://exa", cx);
    let markdown = thread.read_with(cx, |thread, _| {
        let AgentThreadEntry::AssistantMessage(message) = &thread.entries()[1] else {
            panic!("expected an assistant message");
        };
        let AssistantMessageChunk::Message { block, .. } = &message.chunks[0] else {
            panic!("expected a message chunk");
        };
        block
            .blocks()
            .next()
            .and_then(|block| block.markdown().cloned())
            .expect("message markdown")
    });

    // Clicking to the right of the text places the selection at the end of what has streamed.
    let bounds = cx
        .debug_bounds("message-content-1-0-0")
        .expect("streamed message");
    cx.simulate_click(
        point(bounds.right() - px(2.), bounds.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(cx.update(|window, cx| markdown.read(cx).focus_handle(cx).is_focused(window)));

    stream_text("mple.com) далее и ещё", cx);
    assert_eq!(
        markdown.read_with(cx, |markdown, _| markdown.source().to_string()),
        "См. [док](https://example.com) далее и ещё"
    );

    // Activating an item in another pane makes `Workspace` refresh the IME position.
    workspace
        .update_in(cx, |workspace, window, cx| {
            let item = cx.new(workspace::item::test::TestItem::new);
            workspace.add_item(editor_pane, Box::new(item), None, false, false, window, cx);
        })
        .unwrap();
    cx.update(|window, cx| {
        assert!(window.simulate_next_frame(cx) > 0);
    });
}
