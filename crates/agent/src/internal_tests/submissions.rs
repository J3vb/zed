use super::*;

#[gpui::test]
async fn test_native_e2e_helper_waits_for_turn(cx: &mut TestAppContext) {
    use agent_servers::e2e_tests::send_and_wait_for_turn;

    let fake = init_test(cx);
    let (_connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));

    let mut completion = send_and_wait_for_turn(&acp_thread, vec!["hello".into()], cx);
    cx.run_until_parked();
    assert!(
        (&mut completion).now_or_never().is_none(),
        "acceptance must not complete the E2E helper"
    );
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("model request");
    fake.send_text(&model, &request, "hello from the fake model");
    fake.end_stream(&model, &request);
    completion
        .await
        .expect("reported stop completes the helper");
    acp_thread.read_with(cx, |thread, cx| {
        assert!(thread.to_markdown(cx).contains("hello from the fake model"));
    });

    let weak_thread = acp_thread.downgrade();
    drop(acp_thread);
    cx.run_until_parked();
    assert!(
        !weak_thread.is_upgradable(),
        "the helper must not retain the thread"
    );
}

#[gpui::test]
async fn test_native_receipt_outlives_completion_observer(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let content = vec!["retained prompt".into()];
    let (receipt, completion) = cx.update(|cx| {
        let (receipt, completion) =
            connection.submit_native(session_id.clone(), Some(content.clone()), cx);
        let receipt = acp_thread.update(cx, |thread, cx| {
            thread.submit_receipt(content.clone(), receipt, cx)
        });
        (receipt, completion)
    });
    let receipt = receipt.await.expect("acceptance precedes model completion");
    let Some(acp_thread::SubmissionResponse::Accepted(receipt)) = receipt else {
        panic!("native submission returns only acceptance");
    };
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread
                .last_user_message_id()
                .expect("retained user")
                .message_id(),
            receipt.message_id
        );
    });
    acp_thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.foreground_state(),
            Some(acp_v2::StateUpdate::Running(_))
        ));
    });
    drop(completion);
    cx.run_until_parked();
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("driver remains owned");
    let invalid = acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
        "_future",
        Default::default(),
    ));
    acp_thread
        .update(cx, |thread, cx| thread.send(vec![invalid], cx))
        .await
        .expect_err("invalid follow-up must not cancel accepted work");
    fake.send_text(&model, &request, "done");
    fake.end_stream(&model, &request);
    cx.run_until_parked();
    acp_thread.read_with(cx, |thread, _| {
        assert!(
            matches!(thread.foreground_state(), Some(acp_v2::StateUpdate::Idle(idle))
                if idle.stop_reason == Some(acp_v2::StopReason::EndTurn))
        );
    });
}

#[gpui::test]
async fn test_native_follow_up_serializes_and_retry_reuses_message(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let model = fake.model("fake");
    thread.update(cx, |thread, cx| thread.set_model(model.clone(), cx));
    let (first_receipt, first_completion) = cx
        .update(|cx| connection.submit_native(session_id.clone(), Some(vec!["first".into()]), cx));
    let first_receipt = first_receipt.await.expect("first accepted");
    cx.run_until_parked();
    let (second_receipt, second_completion) = cx.update(|cx| {
        connection.submit_native(session_id.clone(), Some(vec!["follow-up".into()]), cx)
    });
    let second_receipt = second_receipt
        .await
        .expect("follow-up accepted after old cleanup");
    assert_eq!(
        first_completion
            .await
            .expect("first driver completed")
            .expect("cancelled"),
        acp_v2::StopReason::Cancelled
    );
    assert!(second_completion.peek().is_none());
    cx.run_until_parked();
    cx.update(|cx| connection.cancel(&session_id, cx))
        .expect("cancellation succeeds");
    assert_eq!(
        second_completion
            .await
            .expect("second driver completed")
            .expect("cancelled"),
        acp_v2::StopReason::Cancelled
    );
    let retry_receipt = acp_thread
        .update(cx, |thread, cx| thread.retry(cx))
        .await
        .expect("retry accepted");
    let Some(acp_thread::SubmissionResponse::Accepted(retry_receipt)) = retry_receipt else {
        panic!("retry returns acceptance");
    };
    assert_eq!(retry_receipt.message_id, second_receipt.message_id);
    cx.run_until_parked();
    let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
    assert_eq!(
        saved
            .messages
            .iter()
            .filter_map(|message| match message.as_ref() {
                Message::User(user) => Some(user.id.message_id()),
                _ => None,
            })
            .collect::<Vec<_>>(),
        vec![first_receipt.message_id, second_receipt.message_id]
    );
    let request = fake
        .pending_completions_for(&model)
        .pop()
        .expect("retry reaches model");
    fake.send_text(&model, &request, "retried");
    fake.end_stream(&model, &request);
    cx.run_until_parked();
    acp_thread.read_with(cx, |thread, cx| {
        assert!(
            matches!(thread.foreground_state(), Some(acp_v2::StateUpdate::Idle(idle))
                if idle.stop_reason == Some(acp_v2::StopReason::EndTurn))
        );
        assert!(thread.to_markdown(cx).contains("retried"));
    });
}

#[gpui::test]
async fn test_native_compact_empty_and_repeated_markers_are_noops(cx: &mut TestAppContext) {
    let fake = init_test(cx);
    let (connection, agent, _project, acp_thread) = setup_native_agent_session(cx).await;
    let session_id = acp_thread.read_with(cx, |thread, _| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    thread.update(cx, |thread, cx| thread.set_model(fake.model("fake"), cx));
    for _ in 0..2 {
        let (receipt, completion) = cx.update(|cx| {
            connection.submit_native(session_id.clone(), Some(vec!["/compact".into()]), cx)
        });
        let receipt = receipt.await.expect("compact accepted");
        assert_eq!(
            completion.await.expect("driver completed").expect("noop"),
            acp_v2::StopReason::EndTurn
        );
        let saved = thread.read_with(cx, |thread, cx| thread.to_db(cx)).await;
        let Some(Message::User(marker)) = saved.messages.last().map(|message| message.as_ref())
        else {
            panic!("compact retains the accepted empty marker");
        };
        assert_eq!(marker.id.message_id(), receipt.message_id);
        assert!(marker.content.is_empty());
        assert!(fake.pending_completions().is_empty());
    }
}
