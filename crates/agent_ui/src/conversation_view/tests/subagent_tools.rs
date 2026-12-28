use super::*;

#[gpui::test]
async fn test_subagent_card_state_follows_the_spawn_tool_call(cx: &mut TestAppContext) {
    use super::super::subagent_card::{SubagentCardState, SubagentEntries, SubagentStatus};

    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let thread = cx.update(|cx| {
        create_test_acp_thread(
            None,
            "parent",
            Rc::new(StubAgentConnection::new()),
            project,
            cx,
        )
    });
    let session_info = acp_v2::Meta::from_iter([(
        acp_thread::SUBAGENT_SESSION_INFO_META_KEY.into(),
        serde_json::to_value(acp_thread::SubagentSessionInfo {
            session_id: acp_v2::SessionId::new("child"),
            message_start_index: 2,
            message_end_index: Some(5),
        })
        .expect("subagent session info should serialize"),
    )]);

    for (id, label, status, output, expected_status, expected_error) in [
        (
            "running",
            "Explore",
            acp_v2::ToolCallStatus::InProgress,
            None,
            SubagentStatus::Running,
            None,
        ),
        (
            "completed",
            "Find the parser",
            acp_v2::ToolCallStatus::Completed,
            Some("Found it"),
            SubagentStatus::Completed,
            None,
        ),
        (
            "failed",
            "Fix the build",
            acp_v2::ToolCallStatus::Failed,
            Some("Model unavailable"),
            SubagentStatus::Failed,
            Some("Model unavailable"),
        ),
        (
            "user-canceled",
            "Explore",
            acp_v2::ToolCallStatus::Failed,
            Some("User canceled"),
            SubagentStatus::Canceled,
            None,
        ),
        (
            "canceled",
            "Explore",
            acp_v2::ToolCallStatus::Cancelled,
            None,
            SubagentStatus::Canceled,
            None,
        ),
    ] {
        let mut update = acp_v2::ToolCallUpdate::new(id)
            .title(label)
            .status(status)
            .meta(session_info.clone());
        if let Some(output) = output {
            update = update.content(vec![output.into()]);
        }
        thread
            .update(cx, |thread, cx| thread.upsert_wire_tool_call(update, cx))
            .expect("spawn tool call should apply");

        let state = thread.read_with(cx, |thread, cx| {
            let (_, tool_call) = thread
                .tool_call(&acp_v2::ToolCallId::new(id))
                .expect("spawn tool call should exist");
            SubagentCardState::from_tool_call(tool_call, cx)
        });
        assert_eq!(state.status, expected_status, "{id}");
        assert_eq!(state.error.as_deref(), expected_error, "{id}");
        assert_eq!(
            state.can_stop,
            expected_status == SubagentStatus::Running,
            "{id}"
        );
        assert_eq!(state.label.as_deref(), Some(label), "{id}");
        assert_eq!(
            state.entries,
            Some(SubagentEntries {
                start: 2,
                end: Some(5),
            }),
            "{id}"
        );
    }
}

#[gpui::test]
async fn test_finished_subagent_tool_call_shows_its_runs_reported_outcome(cx: &mut TestAppContext) {
    use super::super::subagent_card::{SubagentCardState, SubagentStatus};

    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let parent = cx.update(|cx| {
        create_test_acp_thread(None, "parent", connection.clone(), project.clone(), cx)
    });
    let parent_session_id = parent.read_with(cx, |thread, _| thread.session_id().clone());
    let reporting = cx.update(|cx| {
        create_test_acp_subagent(
            parent_session_id.clone(),
            "reporting",
            connection.clone(),
            project.clone(),
            cx,
        )
    });
    let silent = cx.update(|cx| {
        create_test_acp_subagent(
            parent_session_id.clone(),
            "silent",
            connection.clone(),
            project.clone(),
            cx,
        )
    });
    let without_association = cx.update(|cx| {
        create_test_acp_thread(
            Some(parent_session_id),
            "unassociated",
            connection,
            project,
            cx,
        )
    });
    for subagent in [&reporting, &silent, &without_association] {
        subagent
            .update(cx, |subagent, cx| {
                subagent.upsert_assistant_message(
                    acp_v2::AgentMessage::new("work").content(vec!["Working".into()]),
                    cx,
                )
            })
            .expect("subagent work");
    }
    reporting
        .update(cx, |subagent, cx| {
            subagent.update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Cancelled),
                ),
                cx,
            )
        })
        .expect("reported outcome");

    let spawn = |id: &str, status, end, cx: &mut TestAppContext| {
        let session_info = acp_v2::Meta::from_iter([(
            acp_thread::SUBAGENT_SESSION_INFO_META_KEY.into(),
            serde_json::to_value(acp_thread::SubagentSessionInfo {
                session_id: acp_v2::SessionId::new("child"),
                message_start_index: 0,
                message_end_index: end,
            })
            .expect("subagent session info should serialize"),
        )]);
        parent
            .update(cx, |thread, cx| {
                thread.upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new(id)
                        .title("Explore")
                        .status(status)
                        .content(vec!["Found it".into()])
                        .meta(session_info),
                    cx,
                )
            })
            .expect("spawn tool call should apply");
    };
    spawn("finished", acp_v2::ToolCallStatus::Completed, Some(0), cx);
    spawn("running", acp_v2::ToolCallStatus::InProgress, None, cx);

    for (id, subagent, expected) in [
        ("finished", &reporting, SubagentStatus::Canceled),
        ("finished", &silent, SubagentStatus::Completed),
        ("finished", &without_association, SubagentStatus::Completed),
        ("running", &reporting, SubagentStatus::Running),
    ] {
        let state = cx.update(|cx| {
            let parent = parent.read(cx);
            let (_, tool_call) = parent
                .tool_call(&acp_v2::ToolCallId::new(id))
                .expect("spawn tool call should exist");
            SubagentCardState::for_subagent_tool_call(tool_call, Some(subagent.read(cx)), cx)
        });
        let subagent_id = subagent.read_with(cx, |subagent, _| subagent.session_id().clone());
        assert_eq!(state.status, expected, "{id} with {subagent_id}");
    }
}

#[gpui::test]
async fn test_retried_subagent_tool_call_shows_the_retry_state(cx: &mut TestAppContext) {
    use super::super::subagent_card::{SubagentCardState, SubagentEntries, SubagentStatus};

    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection: Rc<dyn AgentConnection> = Rc::new(StubAgentConnection::new());
    let parent = cx.update(|cx| {
        create_test_acp_thread(None, "parent", connection.clone(), project.clone(), cx)
    });
    let parent_session_id = parent.read_with(cx, |thread, _| thread.session_id().clone());
    let subagent = cx
        .update(|cx| create_test_acp_subagent(parent_session_id, "child", connection, project, cx));
    subagent.update(cx, |subagent, cx| {
        subagent
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").capabilities(
                    acp_v2::SubagentSessionCapabilities::new()
                        .cancel(acp_v2::SessionCancelCapabilities::new()),
                ),
                cx,
            )
            .expect("ACP subagent")
    });
    let work = |id: &str, cx: &mut TestAppContext| {
        subagent
            .update(cx, |subagent, cx| {
                subagent.upsert_assistant_message(
                    acp_v2::AgentMessage::new(id).content(vec!["Working".into()]),
                    cx,
                )
            })
            .expect("subagent work");
    };
    let report = |state: acp_v2::StateUpdate, cx: &mut TestAppContext| {
        subagent
            .update(cx, |subagent, cx| subagent.update_session_state(state, cx))
            .expect("reported state");
    };
    let idle = |stop_reason: acp_v2::StopReason| {
        acp_v2::StateUpdate::Idle(acp_v2::IdleStateUpdate::new().stop_reason(stop_reason))
    };
    let mut failure = acp_v2::Error::internal_error();
    failure.message = "connection error".into();
    // The retry's work is a new entry in the same run, with no new message.
    let retry_work = |cx: &mut TestAppContext| {
        subagent
            .update(cx, |subagent, cx| {
                subagent.upsert_wire_tool_call(
                    acp_v2::ToolCallUpdate::new("retry-read")
                        .title("Read file")
                        .status(acp_v2::ToolCallStatus::Completed),
                    cx,
                )
            })
            .expect("retry work");
    };

    work("first", cx);
    report(
        idle(acp_v2::StopReason::Error(
            acp_v2::ErrorStopReason::new().error(failure.clone()),
        )),
        cx,
    );
    let session_info = acp_v2::Meta::from_iter([(
        acp_thread::SUBAGENT_SESSION_INFO_META_KEY.into(),
        serde_json::to_value(acp_thread::SubagentSessionInfo {
            session_id: acp_v2::SessionId::new("child"),
            message_start_index: 0,
            message_end_index: Some(0),
        })
        .expect("subagent session info should serialize"),
    )]);
    parent
        .update(cx, |thread, cx| {
            thread.upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("spawn")
                    .title("Explore")
                    .status(acp_v2::ToolCallStatus::Failed)
                    .content(vec!["connection error".into()])
                    .meta(session_info),
                cx,
            )
        })
        .expect("spawn tool call should apply");
    let card = |cx: &mut TestAppContext| {
        cx.update(|cx| {
            let (_, tool_call) = parent
                .read(cx)
                .tool_call(&acp_v2::ToolCallId::new("spawn"))
                .expect("spawn tool call should exist");
            SubagentCardState::for_subagent_tool_call(tool_call, Some(subagent.read(cx)), cx)
        })
    };
    let assert_card = |status, can_stop, end, cx: &mut TestAppContext| {
        let card = card(cx);
        assert_eq!(card.status, status);
        assert_eq!(card.error, None);
        assert_eq!(card.can_stop, can_stop);
        assert_eq!(card.entries, Some(SubagentEntries { start: 0, end }));
    };
    assert_eq!(card(cx).status, SubagentStatus::Failed);

    report(
        acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
        cx,
    );
    assert_card(SubagentStatus::Running, true, Some(0), cx);
    retry_work(cx);
    report(idle(acp_v2::StopReason::EndTurn), cx);
    assert_card(SubagentStatus::Completed, false, Some(1), cx);

    // A later message to the subagent starts a run of its own.
    subagent.update(cx, |subagent, cx| {
        subagent.push_user_content_block(None, "Next task".into(), cx)
    });
    report(
        acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
        cx,
    );
    assert_card(SubagentStatus::Completed, false, Some(1), cx);
    work("next", cx);
    report(
        idle(acp_v2::StopReason::Error(
            acp_v2::ErrorStopReason::new().error(failure),
        )),
        cx,
    );
    assert_card(SubagentStatus::Completed, false, Some(1), cx);
}
