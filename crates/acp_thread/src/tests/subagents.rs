use super::*;

#[gpui::test]
async fn repeated_child_idle_after_background_output_is_not_another_completion(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (child, _) = new_agent_owned_test_thread(cx).await;
    child.update(cx, |child, cx| {
        child
            .update_v2_subagent_state(acp_v2::StateUpdate::Running(Default::default()), cx)
            .expect("running");
        child
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("foreground").content(vec!["finished".into()]),
                cx,
            )
            .expect("foreground output");
        child
            .update_v2_subagent_state(idle_with(acp_v2::StopReason::EndTurn), cx)
            .expect("idle");
        let boundary = child.entries().len();
        child
            .upsert_wire_tool_call(acp_v2::ToolCallUpdate::new("background"), cx)
            .expect("background update");
        child
            .update_v2_subagent_state(acp_v2::StateUpdate::Idle(Default::default()), cx)
            .expect("another idle snapshot");
        assert!(child.subagent_outcome_after(boundary).is_none());
        assert_eq!(child.subagent_outcomes.len(), 1);
    });
}

#[gpui::test]
async fn test_cancelling_a_subagent_needs_its_parents_permission(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, connection) = new_agent_owned_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("running");
    });
    let refused = thread.update(cx, |thread, cx| thread.cancel(cx));
    assert!(refused.await.is_err());
    assert!(connection.take_cancel_calls().is_empty());

    thread.update(cx, |thread, cx| {
        thread
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").capabilities(
                    acp_v2::SubagentSessionCapabilities::new()
                        .cancel(acp_v2::SessionCancelCapabilities::new()),
                ),
                cx,
            )
            .expect("subagent")
    });
    // A v1 subagent's permission requests are anchored to its tool calls.
    let permission = thread.update(cx, |thread, cx| {
        legacy_permission_request(thread, "edit", cx)
    });
    let cancellation = thread.update(cx, |thread, cx| thread.cancel(cx));
    assert_eq!(
        connection.take_cancel_calls(),
        vec![acp_v2::SessionId::new("child")]
    );
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.pending_permission_requests().count(), 0);
    });
    assert!(matches!(
        permission.await,
        RequestPermissionOutcome::Cancelled
    ));
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(idle_with(acp_v2::StopReason::Cancelled), cx)
            .expect("idle")
    });
    cancellation
        .await
        .expect("the subagent confirmed cancellation");
}

#[gpui::test]
async fn test_a_cancelled_subagent_releases_its_pending_actions(cx: &mut TestAppContext) {
    init_test(cx);
    let (thread, _connection) = new_agent_owned_test_thread(cx).await;
    let running = || acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new());
    thread.update(cx, |thread, cx| {
        thread.update_session_state(running(), cx).expect("running");
    });
    let (generic, legacy, elicitation) = thread.update(cx, |thread, cx| {
        let request = test_generic_permission_request(thread, "allow");
        let (_, generic) = thread.request_permission(request, cx).expect("request");
        let legacy = legacy_permission_request(thread, "edit", cx);
        let session_id = thread.session_id().clone();
        let elicitation = thread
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
            .expect("elicitation");
        (generic, legacy, elicitation)
    });

    // Work that ends normally may leave background requests that still apply.
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(idle_with(acp_v2::StopReason::EndTurn), cx)
            .expect("idle");
        assert_eq!(thread.pending_permission_requests().count(), 2);
        thread.update_session_state(running(), cx).expect("running");
    });

    // Zed did not cancel this subagent: its work stopped with an ancestor's.
    thread.update(cx, |thread, cx| {
        thread
            .update_session_state(idle_with(acp_v2::StopReason::Cancelled), cx)
            .expect("idle");
        assert_eq!(thread.pending_permission_requests().count(), 0);
        let (_, tool_call) = thread
            .tool_call(&acp_v2::ToolCallId::new("edit"))
            .expect("tool call");
        assert_eq!(tool_call.status(), ToolCallStatus::Canceled);
        let elicitation_id = thread
            .entries()
            .iter()
            .find_map(|entry| match entry {
                AgentThreadEntry::Elicitation(id) => Some(id.clone()),
                _ => None,
            })
            .expect("elicitation entry");
        let (_, elicitation) = thread.elicitation(&elicitation_id).expect("elicitation");
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
    assert_eq!(
        generic.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    assert!(matches!(legacy.await, RequestPermissionOutcome::Cancelled));
    assert!(matches!(
        elicitation.await.action,
        acp_v2::ElicitationAction::Cancel
    ));
}

#[gpui::test]
async fn test_agent_owned_sessions_report_activity_without_accepting_prompts(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (thread, _connection) = new_agent_owned_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        assert!(thread.uses_reported_activity());
        assert_eq!(
            thread.foreground_activity(),
            ForegroundActivity::Unconfirmed
        );
        assert!(!thread.can_retry(cx));
        thread
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("agent-owned sessions accept reported state");
        assert_eq!(thread.status(), ThreadStatus::Generating);
    });

    let submission = thread.update(cx, |thread, cx| thread.send(vec!["prompt".into()], cx));
    let submission_id = submission.id;
    cx.run_until_parked();
    assert!(submission.await.is_err());
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread
                .submission(submission_id)
                .expect("rejected prompt")
                .state,
            SubmissionState::Failed(_)
        ));
    });

    let retry = thread.update(cx, |thread, cx| thread.retry(cx));
    cx.run_until_parked();
    assert!(retry.await.is_err());
    thread.read_with(cx, |thread, _| {
        assert!(thread.entries().is_empty());
        assert!(thread.running_turn.is_none());
        assert_eq!(thread.foreground_activity(), ForegroundActivity::Running);
        assert_eq!(thread.activity_generation(), 1);
    });
}

#[gpui::test]
async fn test_register_subagent_keeps_the_first_thread_for_a_session(cx: &mut TestAppContext) {
    init_test(cx);
    let (parent, connection) = new_receipt_test_thread(cx).await;
    let parent_session_id = parent.read_with(cx, |thread, _| thread.session_id().clone());
    let new_child = |session_id: &str, cx: &mut TestAppContext| {
        let connection = connection.clone();
        let parent_session_id = parent_session_id.clone();
        let project = parent.read_with(cx, |thread, _| thread.project().clone());
        let session_id = acp_v2::SessionId::new(session_id);
        cx.update(|cx| {
            let action_log = cx.new(|_| ActionLog::new(project.clone()));
            cx.new(|cx| {
                AcpThread::new(
                    Some(parent_session_id),
                    None,
                    None,
                    connection,
                    project,
                    action_log,
                    session_id,
                    watch::Receiver::constant(acp_v2::PromptCapabilities::new()),
                    cx,
                )
            })
        })
    };
    let first = new_child("child", cx);
    let duplicate = new_child("child", cx);
    let other = new_child("other", cx);
    let spawned = Rc::new(RefCell::new(Vec::new()));
    let _subscription = cx.update(|cx| {
        cx.subscribe(&parent, {
            let spawned = spawned.clone();
            move |_, event, _| {
                if let AcpThreadEvent::SubagentSpawned(session_id) = event {
                    spawned.borrow_mut().push(session_id.to_string());
                }
            }
        })
    });

    parent.update(cx, |parent, cx| {
        parent.register_subagent(first.clone(), cx);
        parent.register_subagent(duplicate.clone(), cx);
        parent.register_subagent(other.clone(), cx);
    });
    cx.run_until_parked();

    assert_eq!(*spawned.borrow(), ["child", "other"]);
    parent.read_with(cx, |parent, _| {
        assert_eq!(
            parent.subagent(&acp_v2::SessionId::new("child")),
            Some(&first)
        );
        assert_eq!(parent.subagents().collect::<Vec<_>>(), [&first, &other]);
    });
}
