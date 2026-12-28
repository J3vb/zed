use super::*;

#[gpui::test]
async fn test_cancel_pending_elicitations_preserves_responded_statuses(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .unwrap()
    });

    let elicitation_id = thread.read_with(cx, |thread, _| {
        let (elicitation_id, _) = only_thread_elicitation(thread);
        elicitation_id
    });

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
        thread.cancel(cx).detach_and_log_err(cx);
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Decline
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Declined));
    });
}

#[gpui::test]
async fn test_session_elicitation_ignores_duplicate_response(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .unwrap()
    });

    let elicitation_id = thread.read_with(cx, |thread, _| {
        let (elicitation_id, _) = only_thread_elicitation(thread);
        elicitation_id
    });

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Decline
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Declined));
    });
}

#[gpui::test]
async fn test_url_elicitation_rejects_non_browser_urls(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    for invalid_url in [
        "not a url",
        "file:///tmp/authorize",
        "data:text/plain,authorize",
        "mailto:user@example.com",
        "zed://settings",
    ] {
        let result = thread.update(cx, |thread, cx| {
            thread.request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id.clone()),
                        "url-1",
                        invalid_url,
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
        });

        let Err(error) = result else {
            panic!("{invalid_url} should not be accepted for URL elicitation");
        };
        assert_eq!(error.code, acp_v2::ErrorCode::InvalidParams);
    }
    thread.read_with(cx, |thread, _| assert!(thread.entries().is_empty()));
}

#[gpui::test]
async fn test_elicitation_rejects_unadvertised_mode(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let result = thread.update(cx, |thread, cx| {
        thread.request_elicitation(
            acp_v2::CreateElicitationRequest::new(
                acp_v2::OtherElicitationMode::new(
                    "future",
                    acp_v2::ElicitationSessionScope::new(session_id),
                    AcpIndexMap::new(),
                ),
                "Use a future input mode",
            ),
            cx,
        )
    });

    let Err(error) = result else {
        panic!("unadvertised elicitation mode should be rejected");
    };
    assert_eq!(error.code, acp_v2::ErrorCode::InvalidParams);
    thread.read_with(cx, |thread, _| assert!(thread.entries().is_empty()));
}

#[gpui::test]
async fn test_request_elicitation_store_rejects_unadvertised_mode(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));

    let result = store.update(cx, |store, cx| {
        store.request_elicitation(
            acp_v2::CreateElicitationRequest::new(
                acp_v2::OtherElicitationMode::new(
                    "future",
                    acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                    AcpIndexMap::new(),
                ),
                "Use a future input mode",
            ),
            cx,
        )
    });

    let Err(error) = result else {
        panic!("unadvertised elicitation mode should be rejected");
    };
    assert_eq!(error.code, acp_v2::ErrorCode::InvalidParams);
    store.read_with(cx, |store, _| assert!(store.elicitations().is_empty()));
}

#[gpui::test]
async fn test_request_elicitation_store_rejects_unrenderable_forms(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let request = |requested_schema: serde_json::Value| {
        serde_json::from_value::<acp_v2::CreateElicitationRequest>(json!({
            "mode": "form",
            "requestId": 1,
            "message": "Fill in the form",
            "requestedSchema": requested_schema,
        }))
        .expect("form request")
    };

    for requested_schema in [
        json!({
            "type": "object",
            "properties": {"when": {"type": "_future"}},
            "required": ["when"],
        }),
        json!({
            "type": "object",
            "properties": {
                "tags": {"type": "array", "items": {"type": "_future"}},
            },
            "required": ["tags"],
        }),
        json!({
            "type": "object",
            "properties": {"name": {"type": "string"}},
            "required": ["name", "missing"],
        }),
        json!({
            "type": "object",
            "properties": {
                "environment": {
                    "type": "string",
                    "enum": ["staging"],
                    "oneOf": [{"const": "production", "title": "Production"}],
                },
            },
        }),
    ] {
        let result = store.update(cx, |store, cx| {
            store.request_elicitation(request(requested_schema.clone()), cx)
        });
        let Err(error) = result else {
            panic!("unrenderable form should be rejected: {requested_schema}");
        };
        assert_eq!(error.code, acp_v2::ErrorCode::InvalidParams);
    }
    store.read_with(cx, |store, _| assert!(store.elicitations().is_empty()));

    let accepted = store.update(cx, |store, cx| {
        store.request_elicitation(
            request(json!({
                    "type": "object",
                    "properties": {
                        "name": {"type": "string"},
                        "when": {"type": "_future"},
                    },
                "required": ["name"],
            })),
            cx,
        )
    });
    assert!(
        accepted.is_ok(),
        "optional properties of unknown types can be left out"
    );
    store.read_with(cx, |store, _| assert_eq!(store.elicitations().len(), 1));
}
