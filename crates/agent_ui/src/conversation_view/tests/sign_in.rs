use super::*;

#[gpui::test]
async fn test_auth_required_on_initial_connect(cx: &mut TestAppContext) {
    init_test(cx);

    for error_source in [
        AuthErrorSource::Marker,
        AuthErrorSource::Sdk,
        AuthErrorSource::V2,
    ] {
        assert_auth_required_on_initial_connect(error_source, cx).await;
    }
}

async fn assert_auth_required_on_initial_connect(
    error_source: AuthErrorSource,
    cx: &mut TestAppContext,
) {
    let mut connection = AuthGatedAgentConnection::new();
    connection.error_source = error_source;
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    // When new_session returns AuthRequired, the server should transition
    // to Connected + Unauthenticated rather than getting stuck in Loading.
    conversation_view.read_with(cx, |view, cx| {
        let connected = view
            .as_connected()
            .expect("Should be in Connected state even though auth is required");
        assert!(view.has_auth_methods());
        assert_eq!(
            connected.connection.auth_methods(),
            connection.auth_methods()
        );
        let [unknown, agent, terminal] = connected.connection.auth_methods() else {
            panic!("expected the complete mixed authentication advertisement");
        };
        assert!(matches!(unknown, acp_v2::AuthMethod::Other(_)));
        assert_eq!(
            serde_json::to_value(unknown).expect("unknown auth method must serialize"),
            json!({
                "type": "_future_login",
                "methodId": AuthGatedAgentConnection::OTHER_AUTH_METHOD_ID,
                "name": "Future Login",
                "description": "Not supported by this client",
                "_meta": {
                    "terminal-auth": {"command": "must-not-run", "args": ["login"]}
                },
                "args": ["must-not-run"],
                "details": {"nested": [1, {"preserve": true}]}
            })
        );
        assert_eq!(
            agent.method_id(),
            &acp_v2::AuthMethodId::new(AuthGatedAgentConnection::AUTH_METHOD_ID)
        );
        assert_eq!(agent.name(), "Test Login");
        assert_eq!(agent.description(), Some("Sign in with the test provider"));
        assert_eq!(
            agent.meta().and_then(|meta| meta.get("fixture")),
            Some(&json!({"nested": ["retain", 7]}))
        );
        assert_eq!(terminal.name(), "Terminal Login");
        assert_eq!(
            connected
                .connection
                .auth_methods()
                .iter()
                .filter(|method| acp_thread::auth_methods::is_supported(method))
                .map(|method| method.method_id().clone())
                .collect::<Vec<_>>(),
            vec![
                acp_v2::AuthMethodId::new(AuthGatedAgentConnection::AUTH_METHOD_ID),
                acp_v2::AuthMethodId::new(AuthGatedAgentConnection::TERMINAL_AUTH_METHOD_ID),
            ]
        );
        let AuthState::Unauthenticated {
            description,
            pending_auth_method,
        } = &connected.auth_state
        else {
            panic!("Auth state should be Unauthenticated");
        };
        let description = description.as_ref().expect("custom auth message").read(cx);
        assert_eq!(description.source(), "Sign in to continue");
        assert_eq!(
            description.options().parse_links_only,
            matches!(error_source, AuthErrorSource::V2)
        );
        assert!(pending_auth_method.is_none());
        assert!(
            !view.supports_logout(),
            "Logout should be hidden while unauthenticated"
        );
        assert!(
            connected.active_id.is_none(),
            "There should be no active thread since no session was created"
        );
        assert!(
            !view.active_thread_renders_request_elicitations(),
            "request elicitations should render outside ThreadView when no thread exists"
        );
        assert!(
            connected.threads.is_empty(),
            "There should be no threads since no session was created"
        );
    });

    conversation_view.read_with(cx, |view, _cx| {
        assert!(
            view.active_thread().is_none(),
            "active_thread() should be None when unauthenticated without a session"
        );
    });

    let selection_text = "selected before authentication";
    conversation_view.update_in(cx, |view, window, cx| {
        assert!(!view.has_pending_selections());
        let buffer = view.project.update(cx, |project, cx| {
            project.create_local_buffer(selection_text, None, false, cx)
        });
        let range =
            buffer.read(cx).anchor_before(0)..buffer.read(cx).anchor_after(selection_text.len());
        view.insert_selection(
            AgentContextSelection::Editor(vec![(buffer, range)]),
            window,
            cx,
        );
    });
    cx.run_until_parked();
    conversation_view.read_with(cx, |view, _cx| {
        assert!(view.active_thread().is_none());
        assert!(view.has_pending_selections());
    });

    for method_id in [
        AuthGatedAgentConnection::OTHER_AUTH_METHOD_ID,
        "unadvertised:login",
    ] {
        conversation_view.update_in(cx, |view, window, cx| {
            view.authenticate(acp_v2::AuthMethodId::new(method_id), window, cx);
            assert!(view.auth_task.is_none());
            assert!(matches!(
                &view
                    .as_connected()
                    .expect("connection must remain")
                    .auth_state,
                AuthState::Unauthenticated {
                    pending_auth_method: None,
                    ..
                }
            ));
        });
    }
    cx.run_until_parked();
    assert!(connection.authenticate_calls.lock().is_empty());
    assert!(connection.terminal_auth_calls.lock().is_empty());
    assert!(!*connection.authenticated.lock());
    conversation_view.read_with(cx, |view, _cx| {
        assert!(view.active_thread().is_none());
        assert!(view.has_pending_selections());
    });

    // Authenticate using the real authenticate flow on ConnectionView.
    // This calls connection.authenticate(), which flips the internal flag,
    // then on success triggers reset() -> new_session() which now succeeds.
    conversation_view.update_in(cx, |view, window, cx| {
        let method_id = acp_v2::AuthMethodId::new(AuthGatedAgentConnection::AUTH_METHOD_ID);
        view.authenticate(method_id.clone(), window, cx);
        let AuthState::Unauthenticated {
            pending_auth_method,
            ..
        } = &view
            .as_connected()
            .expect("connection must remain")
            .auth_state
        else {
            panic!("authentication should be pending before reset");
        };
        assert_eq!(pending_auth_method.as_ref(), Some(&method_id));
        assert!(view.auth_task.is_some());
    });
    cx.run_until_parked();
    assert_eq!(
        *connection.authenticate_calls.lock(),
        vec![acp_v2::AuthMethodId::new(
            AuthGatedAgentConnection::AUTH_METHOD_ID
        )]
    );
    assert_eq!(
        *connection.terminal_auth_calls.lock(),
        vec![acp_v2::AuthMethodId::new(
            AuthGatedAgentConnection::AUTH_METHOD_ID
        )]
    );

    // After auth, the server should have an active thread in the Ok state.
    conversation_view.read_with(cx, |view, cx| {
        let connected = view
            .as_connected()
            .expect("Should still be in Connected state after auth");
        assert_eq!(
            connected.connection.auth_methods(),
            connection.auth_methods()
        );
        assert!(connected.auth_state.is_ok(), "Auth state should be Ok");
        assert!(
            view.supports_logout(),
            "Logout should be available after authentication"
        );
        assert!(
            connected.active_id.is_some(),
            "There should be an active thread after successful auth"
        );
        assert!(
            view.active_thread_renders_request_elicitations(),
            "request elicitations should render inside ThreadView while authenticated"
        );
        assert_eq!(
            connected.threads.len(),
            1,
            "There should be exactly one thread"
        );

        let active = view
            .active_thread()
            .expect("active_thread() should return the new thread");
        if matches!(error_source, AuthErrorSource::V2) {
            assert_eq!(active.read(cx).agent_display_name, "Test Login Agent");
        }
        assert!(
            active.read(cx).thread_error.is_none(),
            "The new thread should have no errors"
        );
        assert!(!view.has_pending_selections());
        assert!(active.read(cx).thread.read(cx).entries().is_empty());
    });

    let (contents, _) = message_editor(&conversation_view, cx)
        .update(cx, |editor, cx| editor.contents(true, cx))
        .await
        .expect("pending selection must resolve after authentication");
    let [acp_v2::ContentBlock::Resource(selection)] = contents.as_slice() else {
        panic!("expected one resolved selection, got {contents:?}");
    };
    let acp_v2::EmbeddedResourceResource::TextResourceContents(selection) = &selection.resource
    else {
        panic!("expected selected text");
    };
    assert_eq!(selection.text, selection_text);

    conversation_view.update_in(cx, |view, window, cx| view.logout(window, cx));
    cx.run_until_parked();

    conversation_view.read_with(cx, |view, _cx| {
        let connected = view
            .as_connected()
            .expect("Should still be in Connected state after logout");
        assert!(
            !connected.auth_state.is_ok(),
            "Auth state should be Unauthenticated after logout"
        );
        assert!(
            !view.supports_logout(),
            "Logout should be hidden after logout"
        );
        assert!(
            view.active_thread().is_some(),
            "The existing thread should still exist after logout"
        );
        assert!(
            !view.active_thread_renders_request_elicitations(),
            "Unauthenticated auth UI should render request elicitations outside ThreadView"
        );
    });
}

#[gpui::test]
async fn test_auth_unavailable_without_supported_methods(cx: &mut TestAppContext) {
    init_test(cx);

    let connection = AuthGatedAgentConnection::new();
    let unsupported_methods = connection
        .auth_methods()
        .iter()
        .filter(|method| !acp_thread::auth_methods::is_supported(method))
        .cloned()
        .collect::<Vec<_>>();
    for auth_methods in [unsupported_methods, Vec::new()] {
        let mut connection = connection.clone();
        connection.auth_methods = auth_methods;
        let (conversation_view, cx) =
            setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
        conversation_view.update_in(cx, |view, window, cx| {
            assert!(!view.has_auth_methods());
            assert!(!view.supports_logout());
            assert_eq!(
                view.as_connected()
                    .expect("auth-required connection must remain")
                    .connection
                    .auth_methods(),
                connection.auth_methods()
            );
            view.authenticate(
                acp_v2::AuthMethodId::new(AuthGatedAgentConnection::OTHER_AUTH_METHOD_ID),
                window,
                cx,
            );
            assert!(view.auth_task.is_none());
            assert!(matches!(
                &view
                    .as_connected()
                    .expect("connection must remain")
                    .auth_state,
                AuthState::Unauthenticated {
                    pending_auth_method: None,
                    ..
                }
            ));
        });
        cx.run_until_parked();
        assert!(connection.authenticate_calls.lock().is_empty());
        assert!(connection.terminal_auth_calls.lock().is_empty());
    }
}
