use super::*;

#[gpui::test]
async fn test_request_elicitation_store_emits_response_when_waiter_is_dropped(
    cx: &mut TestAppContext,
) {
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

    let request_id = acp_v2::RequestId::Number(1);
    let (elicitation_id, response_task) = store.update(cx, |store, cx| {
        store
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationRequestScope::new(request_id.clone()),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .expect("elicitation should succeed")
    });
    drop(response_task);
    cx.run_until_parked();

    store.update(cx, |store, cx| {
        store.cancel_request(&request_id, cx);
    });
    assert_eq!(
        responded_ids.borrow().as_slice(),
        std::slice::from_ref(&elicitation_id)
    );
    store.read_with(cx, |store, _| {
        let (_, elicitation) = store.elicitation(&elicitation_id).expect("elicitation");
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_request_elicitation_store_cancel_all_resolves_cancel(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));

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

    store.update(cx, |store, cx| {
        store.cancel_all(cx);
    });

    assert_eq!(
        response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
}

#[gpui::test]
async fn test_request_elicitation_store_clear_removes_answered_and_cancels_pending(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));

    let first_response_task = store.update(cx, |store, cx| {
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
    let second_response_task = store.update(cx, |store, cx| {
        store
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(2)),
                        acp_v2::ElicitationSchema::new().string("account", true),
                    ),
                    "Provide an account",
                ),
                cx,
            )
            .unwrap()
    });

    let first_elicitation_id = store.read_with(cx, |store, _| {
        let [first, _second] = store.elicitations() else {
            panic!("expected two elicitations, got {:?}", store.elicitations());
        };
        first.id.clone()
    });

    store.update(cx, |store, cx| {
        store.respond_to_elicitation(
            &first_elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Decline),
            cx,
        );
        store.clear(cx);
    });

    assert_eq!(
        first_response_task.await.action,
        acp_v2::ElicitationAction::Decline
    );
    assert_eq!(
        second_response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
    store.read_with(cx, |store, _| assert!(store.elicitations().is_empty()));
}

#[gpui::test]
async fn test_request_elicitation_store_clear_resolved_preserves_outstanding(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");

    let accepted_response_task = store.update(cx, |store, cx| {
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
    let pending_response_task = store.update(cx, |store, cx| {
        store
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(2)),
                        acp_v2::ElicitationSchema::new().string("account", true),
                    ),
                    "Provide an account",
                ),
                cx,
            )
            .unwrap()
    });
    let accepted_url_response_task = store.update(cx, |store, cx| {
        store
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(3)),
                        url_elicitation_id,
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let (accepted_id, pending_id, accepted_url_id) = store.read_with(cx, |store, _| {
        let [accepted, pending, accepted_url] = store.elicitations() else {
            panic!(
                "expected three request-scoped elicitations, got {:?}",
                store.elicitations()
            );
        };
        (
            accepted.id.clone(),
            pending.id.clone(),
            accepted_url.id.clone(),
        )
    });

    store.update(cx, |store, cx| {
        store.respond_to_elicitation(
            &accepted_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
        store.respond_to_elicitation(
            &accepted_url_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        accepted_response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    assert!(matches!(
        accepted_url_response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));

    let cleared_ids = store.update(cx, |store, cx| store.clear_resolved(cx));
    assert_eq!(cleared_ids, vec![accepted_id]);
    store.read_with(cx, |store, _| {
        let [pending, accepted_url] = store.elicitations() else {
            panic!(
                "expected pending and accepted url elicitations, got {:?}",
                store.elicitations()
            );
        };
        assert_eq!(pending.id, pending_id);
        assert!(matches!(pending.status, ElicitationStatus::Pending { .. }));
        assert_eq!(accepted_url.id, accepted_url_id);
        assert!(matches!(accepted_url.status, ElicitationStatus::Accepted));
    });

    store.update(cx, |store, cx| store.clear(cx));
    assert_eq!(
        pending_response_task.await.action,
        acp_v2::ElicitationAction::Cancel
    );
}

#[gpui::test]
async fn test_request_url_elicitation_store_can_be_completed(cx: &mut TestAppContext) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");

    let response_task = store.update(cx, |store, cx| {
        store
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let entry_id = store.read_with(cx, |store, _| {
        let [elicitation] = store.elicitations() else {
            panic!(
                "expected one request-scoped elicitation, got {:?}",
                store.elicitations()
            );
        };
        elicitation.id.clone()
    });

    store.update(cx, |store, cx| {
        store.complete_url_elicitation(&url_elicitation_id, cx);
    });
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(
            elicitation.status,
            ElicitationStatus::Pending { .. }
        ));
    });
    store.update(cx, |store, cx| {
        store.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    store.update(cx, |store, cx| {
        store.complete_url_elicitation(&url_elicitation_id, cx);
    });
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Completed));
    });
}

#[gpui::test]
async fn test_request_url_elicitation_store_cancel_all_cancels_accepted_url(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let store = cx.update(|cx| cx.new(|_| ElicitationStore::default()));
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");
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
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationRequestScope::new(acp_v2::RequestId::Number(1)),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let entry_id = store.read_with(cx, |store, _| {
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
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    assert_eq!(
        responded_ids.borrow().as_slice(),
        std::slice::from_ref(&entry_id)
    );
    store.update(cx, |store, cx| {
        store.cancel_all(cx);
    });
    assert_eq!(
        responded_ids.borrow().as_slice(),
        std::slice::from_ref(&entry_id)
    );
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });

    store.update(cx, |store, cx| {
        store.complete_url_elicitation(&url_elicitation_id, cx);
    });
    store.read_with(cx, |store, _| {
        let Some((_, elicitation)) = store.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}
