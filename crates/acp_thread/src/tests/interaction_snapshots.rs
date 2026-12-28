use super::*;

#[gpui::test]
async fn test_reported_snapshots_are_idempotent_and_preserve_url_interactions(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    thread.update(cx, |thread, cx| thread.mark_activity_unconfirmed(cx));
    let stops = Rc::new(RefCell::new(Vec::new()));
    let usage_updates = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let stops = stops.clone();
            let usage_updates = usage_updates.clone();
            move |_, event, _| match event {
                AcpThreadEvent::Stopped {
                    activity_generation,
                    stop_reason,
                    ..
                } => {
                    stops
                        .borrow_mut()
                        .push((*activity_generation, stop_reason.clone()));
                }
                AcpThreadEvent::TokenUsageUpdated(update) => {
                    usage_updates.borrow_mut().push(*update)
                }
                _ => {}
            }
        })
    });
    let (entry_id, response) = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(thread.session_id().clone()),
                        "current-url",
                        "https://example.com/finish",
                    ),
                    "Continue in browser",
                ),
                cx,
            )
            .expect("URL elicitation")
    });
    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    let idle: acp_v2::StateUpdate = serde_json::from_value(json!({
        "state": "idle", "stopReason": "cancelled"
    }))
    .expect("idle snapshot");
    for _ in 0..2 {
        thread
            .update(cx, |thread, cx| {
                thread.add_output_tokens(Some(7), cx);
                thread.update_session_state(idle.clone(), cx)
            })
            .expect("initial snapshot");
    }
    cx.run_until_parked();
    assert!(stops.borrow().is_empty());
    assert!(
        usage_updates.borrow().is_empty(),
        "usage reported while idle is not part of a turn"
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.activity_generation(), 0);
        assert!(matches!(
            thread
                .elicitation(&entry_id)
                .expect("URL interaction")
                .1
                .status,
            ElicitationStatus::Accepted
        ));
    });
    for output_tokens in [7, 9] {
        thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                    cx,
                )
                .expect("work starts blocked");
            thread.add_output_tokens(Some(output_tokens - 2), cx);
            thread.add_output_tokens(None, cx);
            thread.add_output_tokens(Some(2), cx);
        });
        let generation = thread.read_with(cx, |thread, _| thread.activity_generation());
        let snapshot: acp_v2::StateUpdate = serde_json::from_value(json!({
            "state": "idle", "stopReason": "end_turn"
        }))
        .expect("completion snapshot");
        for _ in 0..2 {
            thread
                .update(cx, |thread, cx| {
                    thread.update_session_state(snapshot.clone(), cx)
                })
                .expect("completion or repeat");
        }
        cx.run_until_parked();
        assert_eq!(stops.borrow().len(), generation as usize);
        assert_eq!(
            usage_updates.borrow().last(),
            Some(&OutputTokensUpdate::Snapshot {
                activity_generation: generation,
                output_tokens
            })
        );
    }
    assert_eq!(
        usage_updates.borrow().len(),
        4,
        "one snapshot per reported output count"
    );
    let correction: acp_v2::StateUpdate = serde_json::from_value(json!({
        "state": "idle", "stopReason": "cancelled"
    }))
    .expect("updated idle information");
    thread
        .update(cx, |thread, cx| thread.update_session_state(correction, cx))
        .expect("idle information changes");
    cx.run_until_parked();
    assert_eq!(stops.borrow().len(), 2);
    thread.update(cx, |thread, cx| {
        assert!(matches!(
            thread.elicitation(&entry_id).expect("URL").1.status,
            ElicitationStatus::Accepted
        ));
        thread.complete_url_elicitation(&"current-url".into(), cx);
    });
}

#[gpui::test]
async fn test_reported_interactions_do_not_invent_foreground_transitions(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let (permission_id, permission) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(test_generic_permission_request(thread, "background"), cx)
            .expect("background permission")
    });
    let (elicitation_id, elicitation) = request_test_form_elicitation(&thread, cx);
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.foreground_activity()),
        ForegroundActivity::Idle
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                cx,
            )
            .expect("blocked foreground work");
        thread.cancel_permission_request(permission_id, cx);
    });
    assert_eq!(
        permission.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.foreground_activity()),
        ForegroundActivity::RequiresAction
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("other foreground work can progress");
    });
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.foreground_activity()),
        ForegroundActivity::Running
    );
    thread.update(cx, |thread, cx| {
        thread.cancel_elicitation(&elicitation_id, cx)
    });
    assert_eq!(elicitation.await.action, acp_v2::ElicitationAction::Cancel);
    cx.run_until_parked();
    assert_eq!(
        thread.read_with(cx, |thread, _| thread.foreground_activity()),
        ForegroundActivity::Running
    );
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("reported end");
        assert_eq!(thread.activity_generation(), 1);
        assert!(thread.latest_submission_id().is_none());
    });
}

#[gpui::test]
async fn test_reported_idle_preserves_unknown_completion_outcomes(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let stops = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let stops = stops.clone();
            move |_, event, _| {
                if let AcpThreadEvent::Stopped { stop_reason, .. } = event {
                    stops.borrow_mut().push(stop_reason.clone());
                }
            }
        })
    });
    for reason in [
        None,
        Some(json!(null)),
        Some(json!(7)),
        Some(json!({"invalid": true})),
        Some(json!("_future")),
    ] {
        let mut snapshot = json!({"state": "idle"});
        if let Some(reason) = reason {
            snapshot["stopReason"] = reason;
        }
        let snapshot: acp_v2::StateUpdate =
            serde_json::from_value(snapshot).expect("tolerant idle decoding");
        thread.update(cx, |thread, cx| {
            thread
                .update_session_state(
                    acp_v2::StateUpdate::RequiresAction(acp_v2::RequiresActionStateUpdate::new()),
                    cx,
                )
                .expect("active interval");
            thread
                .update_session_state(snapshot.clone(), cx)
                .expect("idle");
            thread
                .update_session_state(snapshot, cx)
                .expect("idle repeat");
            assert_eq!(thread.foreground_activity(), ForegroundActivity::Idle);
            assert!(!thread.had_error());
        });
        cx.run_until_parked();
    }
    let stops = stops.borrow();
    assert_eq!(stops.len(), 5);
    assert!(
        stops
            .iter()
            .all(|reason| matches!(reason, None | Some(acp_v2::StopReason::Other(_))))
    );
}
