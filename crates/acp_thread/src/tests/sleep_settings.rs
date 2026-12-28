use super::*;

#[gpui::test]
async fn test_setting_toggle_updates_idle_sleep_prevention_for_running_turn(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    set_prevent_idle_sleep(false, cx);
    let thread = new_test_thread(cx).await;
    let (complete, request) = start_test_turn(&thread, cx);
    cx.run_until_parked();
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    for (enabled, expected_count) in [(true, 1), (true, 1), (false, 0), (false, 0), (true, 1)] {
        set_prevent_idle_sleep(enabled, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), expected_count);
        assert_eq!(
            thread.read_with(cx, |thread, _| thread.status()),
            ThreadStatus::Generating
        );
    }

    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("turn should still be running");
    request.await.expect("turn should complete");
    assert_eq!(cx.active_idle_sleep_preventions(), 0);
    for enabled in [false, true] {
        set_prevent_idle_sleep(enabled, cx);
        cx.run_until_parked();
        assert_eq!(cx.active_idle_sleep_preventions(), 0);
    }
}

#[gpui::test]
async fn test_idle_sleep_prevention_released_on_turn_completion(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    assert!(cx.read(|cx| AgentSettings::get_global(cx).prevent_idle_sleep));
    assert_eq!(cx.active_idle_sleep_preventions(), 0);

    for (delay, expected_count) in [(Duration::ZERO, 1), (Duration::from_secs(2), 0)] {
        cx.set_idle_sleep_prevention_delay(delay);
        for (backend_result, expected_result, expected_had_error) in [
            (
                Ok(acp_v1::StopReason::EndTurn),
                Ok(acp_v1::StopReason::EndTurn),
                false,
            ),
            (
                Ok(acp_v1::StopReason::Cancelled),
                Ok(acp_v1::StopReason::Cancelled),
                false,
            ),
            (
                Ok(acp_v1::StopReason::Refusal),
                Ok(acp_v1::StopReason::Refusal),
                true,
            ),
            (
                Ok(acp_v1::StopReason::MaxTokens),
                Err("output token limit reached"),
                true,
            ),
            (Err(anyhow!("backend failed")), Err("backend failed"), true),
        ] {
            let (complete, request) = start_test_turn(&thread, cx);
            cx.run_until_parked();
            assert_eq!(cx.active_idle_sleep_preventions(), expected_count);
            assert_eq!(
                thread.read_with(cx, |thread, _| thread.status()),
                ThreadStatus::Generating
            );
            assert!(!thread.read_with(cx, |thread, _| thread.had_error()));

            complete
                .send(backend_result.map(acp_v1::PromptResponse::new))
                .expect("turn should still be running");
            let result = request
                .await
                .map(|response| response.map(|response| response.stop_reason))
                .map_err(|error| error.to_string());
            assert_eq!(result, expected_result.map(Some).map_err(String::from));
            assert_eq!(cx.active_idle_sleep_preventions(), 0);
            thread.read_with(cx, |thread, _| {
                assert_eq!(thread.status(), ThreadStatus::Idle);
                assert_eq!(thread.had_error(), expected_had_error);
                assert!(matches!(
                    thread.idle_sleep_prevention,
                    IdleSleepPrevention::Inactive
                ));
            });
            cx.executor().advance_clock(Duration::from_secs(2));
            cx.run_until_parked();
            assert_eq!(cx.active_idle_sleep_preventions(), 0);
        }
    }
}
