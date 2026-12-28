use super::*;

#[gpui::test]
async fn test_unknown_activity_is_unconfirmed_without_ending_work(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let events = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&thread, {
            let events = events.clone();
            move |_, event, _| match event {
                AcpThreadEvent::Stopped {
                    activity_generation,
                    stop_reason,
                    ..
                } => events.borrow_mut().push(format!(
                    "stopped {activity_generation} {}",
                    matches!(stop_reason, Some(acp_v2::StopReason::Error(_)))
                )),
                AcpThreadEvent::ActivityConfirmedIdle => {
                    events.borrow_mut().push("confirmed idle".to_string())
                }
                _ => {}
            }
        })
    });
    let running = || acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new());
    let unknown = || acp_v2::StateUpdate::Unknown(acp_v2::UnknownStateUpdate::new());

    thread.update(cx, |thread, cx| {
        thread.update_session_state(running(), cx).expect("running");
    });
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);

    thread.update(cx, |thread, cx| {
        thread.update_session_state(unknown(), cx).expect("unknown");
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Unknown);
        assert_eq!(thread.status(), ThreadStatus::Unconfirmed);
        assert!(!thread.is_waiting_for_confirmation());
    });
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(running(), cx)
            .expect("running again");
        assert_eq!(
            thread.activity_generation(),
            1,
            "unknown must not end the work that was in progress"
        );
        thread
            .update_session_state(unknown(), cx)
            .expect("unknown again");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new()
                        .stop_reason(acp_v2::StopReason::Error(acp_v2::ErrorStopReason::new())),
                ),
                cx,
            )
            .expect("failed idle");
        assert!(thread.had_error());
    });
    cx.run_until_parked();
    assert_eq!(*events.borrow(), ["stopped 1 true"]);

    events.borrow_mut().clear();
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(unknown(), cx)
            .expect("unknown while idle");
        thread
            .update_session_state(
                acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new()),
                cx,
            )
            .expect("idle");
        assert_eq!(thread.activity_generation(), 1);
    });
    cx.run_until_parked();
    assert_eq!(*events.borrow(), ["confirmed idle"]);
}

#[gpui::test]
async fn test_unconfirmed_activity_waits_for_idle_without_inventing_completion(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for initially_blocked in [false, true] {
        let (thread, connection) = new_receipt_test_thread(cx).await;
        let events = Rc::new(RefCell::new((0, 0)));
        let _subscription = cx.update(|cx| {
            cx.subscribe(&thread, {
                let events = events.clone();
                move |_, event, _| match event {
                    AcpThreadEvent::Stopped { .. } => events.borrow_mut().0 += 1,
                    AcpThreadEvent::ActivityConfirmedIdle => events.borrow_mut().1 += 1,
                    _ => {}
                }
            })
        });
        let mut cancelled = thread.update(cx, |thread, cx| {
            thread.mark_activity_unconfirmed(cx);
            assert_eq!(thread.status(), ThreadStatus::Unconfirmed);
            assert!(thread.foreground_state().is_none());
            assert!(thread.activity_started_at().is_none());
            assert!(thread.activity_duration().is_none());
            assert!(!thread.is_idle_for_retention());
            thread.cancel(cx)
        });
        cx.run_until_parked();
        assert!((&mut cancelled).now_or_never().is_none());
        assert_eq!(connection.take_cancel_calls().len(), 1);
        if initially_blocked {
            thread.update(cx, |thread, cx| {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::RequiresAction(
                            acp_v2::RequiresActionStateUpdate::new(),
                        ),
                        cx,
                    )
                    .expect("first report is blocked work");
                thread.mark_activity_unconfirmed(cx);
                assert_eq!(
                    thread.foreground_activity(),
                    ForegroundActivity::RequiresAction
                );
                assert_eq!(thread.activity_generation(), 1);
            });
            cx.run_until_parked();
            assert!((&mut cancelled).now_or_never().is_none());
        }
        for _ in 0..2 {
            thread.update(cx, |thread, cx| {
                thread
                    .update_session_state(
                        acp_v2::StateUpdate::Idle(
                            acp_v2::IdleStateUpdate::new()
                                .stop_reason(acp_v2::StopReason::Cancelled),
                        ),
                        cx,
                    )
                    .expect("confirmed idle");
            });
        }
        cancelled.await.expect("stop is now confirmed");
        cx.run_until_parked();
        assert_eq!(
            *events.borrow(),
            (
                usize::from(initially_blocked),
                usize::from(!initially_blocked)
            )
        );
        thread.read_with(cx, |thread, _| {
            assert_eq!(thread.status(), ThreadStatus::Idle);
            assert_eq!(thread.activity_generation(), u64::from(initially_blocked));
            assert!(thread.is_idle_for_retention());
        });
    }
}

#[gpui::test]
async fn test_unconfirmed_stop_reports_observation_loss(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _) = new_receipt_test_thread(cx).await;
    let mut cancelled = thread.update(cx, |thread, cx| {
        thread.mark_activity_unconfirmed(cx);
        thread.cancel(cx)
    });
    cx.run_until_parked();
    assert!((&mut cancelled).now_or_never().is_none());
    thread.update(cx, |thread, cx| thread.handle_connection_lost(cx));
    assert!(
        cancelled
            .await
            .expect_err("observation loss cannot confirm stop")
            .to_string()
            .contains("before cancellation was confirmed")
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::Unconfirmed
        );
        assert_eq!(thread.activity_generation(), 0);
        assert!(thread.activity_duration().is_none());
    });
}
