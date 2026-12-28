use super::*;

#[gpui::test]
async fn test_idle_sleep_prevention_overlaps_distinct_threads_and_subagent(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let parent = new_test_thread(cx).await;
    let independent = new_test_thread(cx).await;
    let subagent = cx.update(|cx| {
        let parent = parent.read(cx);
        let session_id = parent.session_id().clone();
        let connection = parent.connection.clone();
        let project = parent.project.clone();
        let action_log = cx.new(|_| ActionLog::new(project.clone()));
        cx.new(|cx| {
            AcpThread::new(
                Some(session_id),
                None,
                None,
                connection,
                project,
                action_log,
                acp_v2::SessionId::new("subagent"),
                watch::Receiver::constant(acp_v2::PromptCapabilities::new()),
                cx,
            )
        })
    });
    assert_ne!(parent.entity_id(), independent.entity_id());
    assert_ne!(parent.entity_id(), subagent.entity_id());
    assert_ne!(independent.entity_id(), subagent.entity_id());
    assert_eq!(
        subagent.read_with(cx, |thread, _| thread.parent_session_id().cloned()),
        Some(parent.read_with(cx, |thread, _| thread.session_id().clone()))
    );

    let (parent_complete, parent_request) = start_test_turn(&parent, cx);
    let (independent_complete, independent_request) = start_test_turn(&independent, cx);
    let (subagent_complete, subagent_request) = start_test_turn(&subagent, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 3);

    let parent_cancel = parent.update(cx, |thread, cx| thread.cancel(cx));
    assert_eq!(cx.active_idle_sleep_preventions(), 2);
    parent_complete
        .send(Ok(acp_v1::PromptResponse::new(
            acp_v1::StopReason::Cancelled,
        )))
        .expect("parent backend should still be running");
    parent_cancel.await.expect("cancellation succeeds");
    parent_request.await.expect("parent turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 2);

    independent_complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("independent turn should still be running");
    independent_request
        .await
        .expect("independent turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    assert_eq!(
        subagent.read_with(cx, |thread, _| thread.status()),
        ThreadStatus::Generating
    );

    subagent_complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("subagent should still be running");
    subagent_request
        .await
        .expect("subagent turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_cancel_releases_pending_idle_sleep_prevention(cx: &mut TestAppContext) {
    init_test(cx);
    for (delay, acquisition_fails, expected_count) in [
        (Duration::ZERO, false, 1),
        (Duration::from_secs(2), false, 0),
        (Duration::from_secs(2), true, 0),
    ] {
        cx.set_idle_sleep_prevention_delay(delay);
        cx.set_idle_sleep_prevention_fails(acquisition_fails);
        let thread = new_test_thread(cx).await;
        let (complete, request) = start_test_turn(&thread, cx);
        assert_eq!(cx.active_idle_sleep_preventions(), expected_count);
        thread.read_with(cx, |thread, _| {
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Acquiring { .. }
            ));
        });

        let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        thread.read_with(cx, |thread, _| {
            assert_eq!(thread.status(), ThreadStatus::Idle);
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Inactive
            ));
        });

        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("backend should still be running");
        cancel.await.expect("cancellation succeeds");
        request.await.expect("turn should complete");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}

#[gpui::test]
async fn test_setting_disables_pending_idle_sleep_prevention(cx: &mut TestAppContext) {
    init_test(cx);
    cx.set_idle_sleep_prevention_delay(Duration::from_secs(2));
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    set_prevent_idle_sleep(false, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.status(), ThreadStatus::Generating);
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Inactive
        ));
    });

    set_prevent_idle_sleep(true, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    set_prevent_idle_sleep(true, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Active { .. }
        ));
    });

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_follow_up_keeps_pending_idle_sleep_prevention(cx: &mut TestAppContext) {
    init_test(cx);
    cx.set_idle_sleep_prevention_delay(Duration::from_secs(2));
    let thread = new_test_thread(cx).await;
    let (first_complete, first_request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    cx.executor().advance_clock(Duration::from_secs(1));
    let (second_complete, second_request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.running_turn.as_ref().map(|turn| turn.id), Some(2));
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Acquiring { .. }
        ));
    });
    cx.executor().advance_clock(Duration::from_secs(1));
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Active { .. }
        ));
    });

    first_complete
        .send(Ok(acp_v1::PromptResponse::new(
            acp_v1::StopReason::Cancelled,
        )))
        .expect("first backend should still be running");
    first_request.await.expect("first turn should complete");
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 1);
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.running_turn.as_ref().map(|turn| turn.id), Some(2));
        assert!(matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Active { .. }
        ));
    });

    second_complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("second backend should still be running");
    second_request.await.expect("second turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
}

#[gpui::test]
async fn test_dropping_thread_releases_idle_sleep_prevention(cx: &mut TestAppContext) {
    init_test(cx);
    for (delay, expected_count) in [(Duration::ZERO, 1), (Duration::from_secs(2), 0)] {
        cx.set_idle_sleep_prevention_delay(delay);
        let thread = new_test_thread(cx).await;
        let weak_thread = thread.downgrade();
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), expected_count);

        cx.update(|_| drop(thread));
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(2));
        cx.run_until_parked();
        assert!(weak_thread.upgrade().is_none());
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        assert!(request.await.is_err());
        drop(complete);
    }
}

#[gpui::test]
async fn test_idle_sleep_prevention_failure_retries_only_on_setting_toggle(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    for delay in [Duration::ZERO, Duration::from_secs(2)] {
        cx.set_idle_sleep_prevention_delay(delay);
        cx.set_idle_sleep_prevention_fails(true);
        let thread = new_test_thread(cx).await;
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        thread.read_with(cx, |thread, _| {
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Failed
            ));
            assert_eq!(thread.status(), ThreadStatus::Generating);
            assert!(!thread.had_error());
        });

        cx.set_idle_sleep_prevention_fails(false);
        set_prevent_idle_sleep(true, cx);
        cx.run_until_parked();
        cx.executor().advance_clock(Duration::from_secs(4));
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        assert!(thread.read_with(cx, |thread, _| matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Failed
        )));

        set_prevent_idle_sleep(false, cx);
        cx.run_until_parked();
        assert!(!thread.read_with(cx, |thread, _| matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Failed
        )));
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
        set_prevent_idle_sleep(true, cx);
        cx.run_until_parked();
        cx.executor().advance_clock(delay);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
        thread.read_with(cx, |thread, _| {
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Active { .. }
            ));
        });

        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("turn should still be running");
        request.await.expect("turn should complete");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}

#[gpui::test]
async fn test_idle_sleep_prevention_failure_clears_when_turn_stops(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    for cancel_turn in [false, true] {
        cx.set_idle_sleep_prevention_fails(true);
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        assert!(thread.read_with(cx, |thread, _| matches!(
            thread.idle_sleep_prevention,
            IdleSleepPrevention::Failed
        )));

        let cancel = if cancel_turn {
            let cancel = thread.update(cx, |thread, cx| thread.cancel(cx));
            thread.read_with(cx, |thread, _| {
                assert!(matches!(
                    thread.idle_sleep_prevention,
                    IdleSleepPrevention::Inactive
                ));
                assert_eq!(thread.status(), ThreadStatus::Idle);
            });
            Some(cancel)
        } else {
            None
        };
        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("backend should still be running");
        if let Some(cancel) = cancel {
            cancel.await.expect("cancellation succeeds");
        }
        request.await.expect("turn should complete");
        thread.read_with(cx, |thread, _| {
            assert!(matches!(
                thread.idle_sleep_prevention,
                IdleSleepPrevention::Inactive
            ));
            assert_eq!(thread.status(), ThreadStatus::Idle);
        });
        assert_eq!(cx.active_idle_sleep_preventions(), 0);

        cx.set_idle_sleep_prevention_fails(false);
        let (complete, request) = start_test_turn(&thread, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 1);
        complete
            .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
            .expect("next turn should still be running");
        request.await.expect("next turn should complete");
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}
