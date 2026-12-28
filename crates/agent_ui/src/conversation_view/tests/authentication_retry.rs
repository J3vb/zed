use super::*;

#[gpui::test]
async fn test_pending_selections_survive_connection_retry(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = StubAgentConnection::new().with_supports_load_session(true);
    let (server, fail) = FlakyAgentServer::new(connection);
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;

    conversation_view.update_in(cx, |view, window, cx| {
        assert!(matches!(view.server_state, ServerState::LoadError { .. }));
        assert!(!view.has_pending_selections());
        view.insert_selection(
            AgentContextSelection::Terminal(vec!["first selection".into()]),
            window,
            cx,
        );
        view.retry_connection(window, cx);
        assert!(matches!(view.server_state, ServerState::Loading { .. }));
        view.insert_selection(
            AgentContextSelection::Terminal(vec!["second selection".into()]),
            window,
            cx,
        );
    });
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, _cx| {
        assert!(matches!(view.server_state, ServerState::LoadError { .. }));
        assert!(view.active_thread().is_none());
        assert!(view.has_pending_selections());
    });

    fail.store(false, std::sync::atomic::Ordering::SeqCst);
    conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, cx| {
        assert!(!view.has_pending_selections());
        let active = view.active_thread().expect("expected a thread after retry");
        assert!(active.read(cx).thread.read(cx).entries().is_empty());
    });
    let editor = message_editor(&conversation_view, cx);
    let (contents, _) = editor
        .update(cx, |editor, cx| editor.contents(true, cx))
        .await
        .expect("pending selections must resolve after retry");
    let [
        acp_v2::ContentBlock::Resource(first),
        acp_v2::ContentBlock::Text(separator),
        acp_v2::ContentBlock::Resource(second),
    ] = contents.as_slice()
    else {
        panic!("expected exactly two resolved selections, got {contents:?}");
    };
    assert_eq!(separator.text, " ");
    for (selection, expected) in [(first, "first selection"), (second, "second selection")] {
        let acp_v2::EmbeddedResourceResource::TextResourceContents(selection) = &selection.resource
        else {
            panic!("expected selected text");
        };
        assert_eq!(selection.text, expected);
    }

    editor.update_in(cx, |editor, window, cx| editor.clear(window, cx));
    conversation_view.update_in(cx, |view, window, cx| view.retry_connection(window, cx));
    cx.run_until_parked();

    let (contents, _) = message_editor(&conversation_view, cx)
        .update(cx, |editor, cx| editor.contents(true, cx))
        .await
        .expect("message contents must resolve after another retry");
    assert!(contents.is_empty(), "delivered selections must not replay");
}

#[gpui::test]
async fn auth_preflight_preserves_pending_start_and_leaves_open_thread_alone(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for sign_in_in_zed in [false, true] {
        let mut connection = AuthGatedAgentConnection::new();
        let signed_out = acp_v2::AuthStatusResponse::new(acp_v2::AuthState::Unauthenticated);
        let (mut reports, receiver) = watch::channel(Some(signed_out.clone()));
        connection.auth_status = Some(receiver);
        let initial_content = AgentInitialContent::ContentBlock {
            blocks: vec!["keep my draft".into()],
            auto_submit: false,
        };
        let (view, cx) = setup_conversation_view_with_initial_content(
            StubAgentServer::new(connection.clone()),
            initial_content,
            cx,
        )
        .await;
        assert_eq!(*connection.new_session_calls.lock(), 0);
        assert!(view.read_with(cx, |view, _| view.has_auth_methods()));

        if sign_in_in_zed {
            // A terminal login need not result in a notification.
            view.update_in(cx, |view, window, cx| {
                view.authenticate(AuthGatedAgentConnection::AUTH_METHOD_ID.into(), window, cx)
            });
        } else {
            *connection.authenticated.lock() = true;
            reports
                .send(Some(acp_v2::AuthStatusResponse::new(
                    acp_v2::AuthState::Authenticated,
                )))
                .expect("report login");
        }
        cx.run_until_parked();
        let thread = active_thread(&view, cx);
        reports.send(Some(signed_out)).expect("report sign-out");
        cx.run_until_parked();
        assert_eq!(active_thread(&view, cx), thread);
        assert_eq!(
            message_editor(&view, cx).read_with(cx, |editor, cx| editor.text(cx)),
            "keep my draft"
        );
        assert!(view.read_with(cx, |view, _| {
            view.as_connected().expect("open thread").auth_state.is_ok()
        }));
        assert_eq!(*connection.new_session_calls.lock(), 1);
    }
}

#[gpui::test]
async fn auth_preflight_times_out_and_does_not_override_auth_required(cx: &mut TestAppContext) {
    init_test(cx);
    let mut connection = AuthGatedAgentConnection::new();
    let (mut reports, receiver) = watch::channel(None);
    connection.auth_status = Some(receiver);
    let (view, cx) = setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    assert_eq!(*connection.new_session_calls.lock(), 0);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    // session/new, not the optional probe, knows whether it was allowed.
    reports
        .send(Some(acp_v2::AuthStatusResponse::new(
            acp_v2::AuthState::Authenticated,
        )))
        .expect("late reply");
    cx.run_until_parked();
    assert_eq!(*connection.new_session_calls.lock(), 1);
    view.read_with(cx, |view, cx| {
        let AuthState::Unauthenticated {
            description: Some(description),
            ..
        } = &view.as_connected().expect("auth callout").auth_state
        else {
            panic!("expected sign-in")
        };
        assert_eq!(description.read(cx).source(), "Sign in to continue");
    });
    reports
        .send(Some(acp_v2::AuthStatusResponse::new(
            acp_v2::AuthState::Unauthenticated,
        )))
        .expect("previous login expired");
    view.update_in(cx, |view, window, cx| {
        view.authenticate(AuthGatedAgentConnection::AUTH_METHOD_ID.into(), window, cx)
    });
    cx.run_until_parked();
    assert_eq!(
        *connection.new_session_calls.lock(),
        2,
        "a stale snapshot must not prevent retry after sign-in"
    );
    assert!(view.read_with(cx, |view, _| view.active_thread().is_some()));
}

#[gpui::test]
async fn v2_sign_in_and_thread_errors_keep_markdown_punctuation(cx: &mut TestAppContext) {
    init_test(cx);
    let mut connection = AuthGatedAgentConnection::new();
    connection.error_source = AuthErrorSource::V2;
    let (view, cx) = setup_conversation_view(StubAgentServer::new(connection), cx).await;

    let assert_literal = |document: &Markdown, message: &str| {
        let parsed = document.parsed_markdown_snapshot();
        assert!(parsed.source().contains(message));
        assert_eq!(
            parsed.events().as_ref(),
            &[(
                0..parsed.source().len(),
                markdown::parser::MarkdownEvent::Text
            )]
        );
    };
    let message = "Check [credentials](_keys_) for **this account**";
    view.update(cx, |view, cx| {
        view.authentication_failed(
            anyhow!(agent_client_protocol::Error::new(-32603, message)),
            cx,
        );
    });
    cx.run_until_parked();
    view.read_with(cx, |view, cx| {
        let AuthState::Unauthenticated {
            description: Some(description),
            ..
        } = &view.as_connected().expect("connected").auth_state
        else {
            panic!("expected sign-in error");
        };
        assert_literal(description.read(cx), message);
    });

    view.update_in(cx, |view, window, cx| {
        view.authenticate(AuthGatedAgentConnection::AUTH_METHOD_ID.into(), window, cx);
    });
    cx.run_until_parked();
    let thread = active_thread(&view, cx);
    for message in ["Failed to read `_draft_.md`", "Could not open [file](path)"] {
        let document = thread.update_in(cx, |view, window, cx| {
            view.handle_thread_error(
                anyhow!(agent_client_protocol::Error::new(-32603, message)),
                cx,
            );
            view.render_thread_error(window, cx).expect("error callout");
            view.thread_error_markdown.clone().expect("error document")
        });
        cx.run_until_parked();
        document.read_with(cx, |document, _| assert_literal(document, message));
    }
}
