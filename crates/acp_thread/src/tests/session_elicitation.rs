use super::*;

#[gpui::test]
async fn test_request_scoped_elicitation_store_accepts_response(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let request: acp_v2::CreateElicitationRequest = serde_json::from_value(serde_json::json!({
        "mode": "form",
        "requestId": "0001",
        "message": "Provide details",
        "_meta": {"request": {"opaque": [1, null]}},
        "requestedSchema": {
            "type": "object",
            "_meta": {"schema": {}},
            "properties": {
                "future": {"type": "_location", "nested": {"precision": "city"},
                           "_meta": {"property": [null]}},
                "formatted": {"type": "string", "format": "_future",
                              "_meta": {"format": true}},
                "items": {"type": "array",
                          "items": {"type": "_token", "values": ["b", "a"],
                                    "_meta": {"items": {}}}}
            }
        }
    }))
    .unwrap();

    let response_task = store.update(cx, |store, cx| {
        store.request_elicitation(request.clone(), cx).unwrap()
    });

    let elicitation_id = store.read_with(cx, |store, _| {
        let [elicitation] = store.elicitations() else {
            panic!(
                "expected one elicitation entry, got {:?}",
                store.elicitations()
            );
        };
        let acp_v2::ElicitationScope::Request(scope) = elicitation.request.scope() else {
            panic!("expected request-scoped elicitation");
        };
        assert_eq!(scope.request_id, acp_v2::RequestId::Str("0001".into()));
        assert_eq!(elicitation.request, request);
        elicitation.id.clone()
    });

    let response = acp_v2::CreateElicitationResponse::new(acp_v2::OtherElicitationAction::new(
        "_defer",
        AcpIndexMap::from([(
            "reason".to_string(),
            serde_json::json!({"opaque": [1, null]}),
        )]),
    ))
    .meta(serde_json::Map::from_iter([(
        "response".to_string(),
        serde_json::json!({"nested": {}}),
    )]));
    store.update(cx, |store, cx| {
        store.respond_to_elicitation(&elicitation_id, response.clone(), cx);
        store.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAcceptAction::new()),
            cx,
        );
    });

    assert_eq!(response_task.await, response);
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert_eq!(elicitation.request, request);
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_request_elicitation_store_ignores_duplicate_response(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let responded_ids = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        let responded_ids = responded_ids.clone();
        cx.subscribe(&store, move |_, event, _| {
            if let ElicitationStoreEvent::ElicitationResponded(id) = event {
                responded_ids.borrow_mut().push(id.clone());
            }
        })
    });

    let response_task = store.update(cx, |store, cx| {
        store
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .unwrap()
    });

    let elicitation_id = store.read_with(cx, |store, _| {
        let [elicitation] = store.elicitations() else {
            panic!(
                "expected one elicitation entry, got {:?}",
                store.elicitations()
            );
        };
        elicitation.id.clone()
    });

    store.update(cx, |store, cx| {
        store.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
        store.respond_to_elicitation(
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
    assert_eq!(
        responded_ids.borrow().as_slice(),
        std::slice::from_ref(&elicitation_id)
    );
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Declined));
    });
}

#[gpui::test]
async fn test_cancel_session_elicitation_by_id_resolves_cancel(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let (elicitation_id, response_task) = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation_with_id(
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

    thread.update(cx, |thread, cx| {
        thread.cancel_elicitation(&elicitation_id, cx);
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_cancel_pending_session_elicitation_resolves_cancel(cx: &mut TestAppContext) {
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
        thread.cancel(cx).detach_and_log_err(cx);
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

fn request_test_session_elicitation(
    thread: WeakEntity<AcpThread>,
    session_id: acp_v2::SessionId,
    cx: &mut AsyncApp,
) -> Result<Task<acp_v2::CreateElicitationResponse>> {
    thread.update(cx, |thread, cx| {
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
            .map_err(|error| anyhow!(error))
    })?
}

#[gpui::test]
async fn test_prompt_error_cancels_pending_session_elicitation(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let elicitation_action = Rc::new(RefCell::new(None));
    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        let elicitation_action = elicitation_action.clone();
        move |request, thread, mut cx| {
            let elicitation_action = elicitation_action.clone();
            async move {
                let response_task =
                    request_test_session_elicitation(thread, request.session_id, &mut cx)?;
                cx.spawn(async move |_cx| {
                    let response = response_task.await;
                    *elicitation_action.borrow_mut() = Some(response.action);
                })
                .detach();

                Err(anyhow!("prompt failed"))
            }
            .boxed_local()
        }
    }));
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("new session should succeed");

    let result = thread
        .update(cx, |thread, cx| thread.send(vec!["hello".into()], cx))
        .await;

    assert!(result.is_err());
    cx.run_until_parked();
    assert_eq!(
        *elicitation_action.borrow(),
        Some(acp_v2::ElicitationAction::Cancel)
    );
    thread.read_with(cx, |thread, _| {
        let Some(elicitation) = thread.entries().iter().find_map(|entry| match entry {
            AgentThreadEntry::Elicitation(id) => {
                thread.elicitation(id).map(|(_, elicitation)| elicitation)
            }
            _ => None,
        }) else {
            panic!("expected an elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_max_tokens_cancels_pending_session_elicitation(cx: &mut TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let elicitation_action = Rc::new(RefCell::new(None));
    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        let elicitation_action = elicitation_action.clone();
        move |request, thread, mut cx| {
            let elicitation_action = elicitation_action.clone();
            async move {
                let response_task =
                    request_test_session_elicitation(thread, request.session_id, &mut cx)?;
                cx.spawn(async move |_cx| {
                    let response = response_task.await;
                    *elicitation_action.borrow_mut() = Some(response.action);
                })
                .detach();

                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::MaxTokens))
            }
            .boxed_local()
        }
    }));
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("new session should succeed");

    let result = thread
        .update(cx, |thread, cx| thread.send(vec!["hello".into()], cx))
        .await;

    assert!(result.is_err());
    cx.run_until_parked();
    assert_eq!(
        *elicitation_action.borrow(),
        Some(acp_v2::ElicitationAction::Cancel)
    );
    thread.read_with(cx, |thread, _| {
        let Some(elicitation) = thread.entries().iter().find_map(|entry| match entry {
            AgentThreadEntry::Elicitation(id) => {
                thread.elicitation(id).map(|(_, elicitation)| elicitation)
            }
            _ => None,
        }) else {
            panic!("expected an elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_cancel_request_scoped_elicitation_resolves_cancel(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));

    let (elicitation_id, response_task) = store.update(cx, |store, cx| {
        store
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .unwrap()
    });

    store.update(cx, |store, cx| {
        store.cancel_elicitation(&elicitation_id, cx);
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}
