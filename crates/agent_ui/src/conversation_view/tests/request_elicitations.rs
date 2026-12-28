use super::*;

#[gpui::test]
async fn test_drop_preserves_shared_pending_request_elicitations(cx: &mut TestAppContext) {
    init_test(cx);

    let response = Arc::new(Mutex::new(None));
    let server = ReleaseRequestElicitationServer {
        response: response.clone(),
    };
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    let _connection = conversation_view
        .read_with(cx, |view, _cx| view.request_elicitation_connection())
        .expect("conversation should have an active connection");
    let store = _connection
        .request_elicitations()
        .expect("connection should expose request elicitations");
    store.read_with(cx, |store, _cx| {
        assert_eq!(
            store.elicitations().len(),
            1,
            "test should start with one pending request elicitation"
        );
    });

    assert_eq!(*response.lock(), None);
    let weak_view = conversation_view.downgrade();
    drop(conversation_view);
    cx.update(|_, _| {});
    cx.run_until_parked();

    assert!(!weak_view.is_upgradable());
    store.read_with(cx, |store, _cx| {
        assert_eq!(
            store.elicitations().len(),
            1,
            "view release should not clear connection-wide request elicitations"
        );
    });
    assert_eq!(*response.lock(), None);

    store.update(cx, |store, cx| store.clear(cx));
    cx.run_until_parked();
    assert!(matches!(
        response.lock().as_ref(),
        Some(acp_v2::ElicitationAction::Cancel)
    ));
}

#[gpui::test]
async fn test_state_transition_preserves_shared_pending_request_elicitations(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let response = Arc::new(Mutex::new(None));
    let server = ReleaseRequestElicitationServer {
        response: response.clone(),
    };
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    let connection = conversation_view
        .read_with(cx, |view, _cx| view.request_elicitation_connection())
        .expect("conversation should have an active connection");
    let store = connection
        .request_elicitations()
        .expect("connection should expose request elicitations");
    store.read_with(cx, |store, _cx| {
        assert_eq!(
            store.elicitations().len(),
            1,
            "test should start with one pending request elicitation"
        );
    });

    conversation_view.update(cx, |view, cx| {
        view.set_server_state(
            ServerState::LoadError {
                error: LoadError::Other("load failed".into()),
            },
            cx,
        );
    });
    cx.run_until_parked();

    store.read_with(cx, |store, _cx| {
        assert_eq!(
            store.elicitations().len(),
            1,
            "leaving a connection should not clear connection-wide request elicitations"
        );
    });
    assert_eq!(*response.lock(), None);

    store.update(cx, |store, cx| store.clear(cx));
    cx.run_until_parked();
    assert!(matches!(
        response.lock().as_ref(),
        Some(acp_v2::ElicitationAction::Cancel)
    ));
}

#[gpui::test]
async fn test_successful_session_creation_clears_resolved_request_elicitations(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let response = Arc::new(Mutex::new(None));
    let server = SessionCreationRequestElicitationServer {
        store: store.clone(),
        response: response.clone(),
    };
    let (conversation_view, cx) = setup_conversation_view(server, cx).await;
    let first_request_id = acp_v2::RequestId::Number(1);
    let second_request_id = acp_v2::RequestId::Number(2);
    let first_elicitation_id = store.read_with(cx, |store, _cx| {
        assert_eq!(
            store.elicitations().len(),
            2,
            "session creation should be waiting on one prompt with another prompt still pending"
        );
        store
            .elicitations()
            .iter()
            .find_map(|elicitation| {
                let acp_v2::ElicitationScope::Request(scope) = elicitation.request.scope() else {
                    return None;
                };
                (&scope.request_id == &first_request_id).then(|| elicitation.id.clone())
            })
            .expect("first request-scoped elicitation should exist")
    });

    store.update(cx, |store, cx| {
        store.respond_to_elicitation(
            &first_elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    cx.run_until_parked();

    assert!(matches!(
        response.lock().as_ref(),
        Some(acp_v2::ElicitationAction::Accept(_))
    ));
    conversation_view.read_with(cx, |view, _cx| {
        let connected = view
            .as_connected()
            .expect("session creation should complete successfully");
        assert!(
            connected.active_id.is_some(),
            "successful session creation should install an active thread"
        );
    });
    store.read_with(cx, |store, _cx| {
        let [remaining] = store.elicitations() else {
            panic!(
                "expected only the pending request elicitation to remain, got {:?}",
                store.elicitations()
            );
        };
        let acp_v2::ElicitationScope::Request(scope) = remaining.request.scope() else {
            panic!("expected request-scoped elicitation");
        };
        assert_eq!(scope.request_id, second_request_id);
        assert!(matches!(
            remaining.status,
            ElicitationStatus::Pending { .. }
        ));
    });

    store.update(cx, |store, cx| store.clear(cx));
    cx.run_until_parked();
}
