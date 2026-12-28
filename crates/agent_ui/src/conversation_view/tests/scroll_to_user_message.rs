use super::*;

#[gpui::test]
async fn test_scroll_to_most_recent_user_prompt_falls_back_to_bottom_without_user_messages(
    cx: &mut TestAppContext,
) {
    init_test(cx);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;

    // With no entries, scrolling should be a no-op and must not panic.
    active_thread(&conversation_view, cx).update(cx, |view, cx| {
        view.scroll_to_user_message_index(None, cx);
        let scroll_top = view.list_state.logical_scroll_top();
        assert_eq!(scroll_top.item_ix, 0);
    });
}

#[gpui::test]
async fn test_scroll_to_user_message_lands_on_ask_user_elicitation_answer(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("ask-user-1");
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(
        acp_v1::ToolCall::new(
            acp_v1::ToolCallId::new(tool_call_id.0.clone()),
            "Which directory should we explore?",
        )
        .kind(acp_v1::ToolKind::Other)
        .status(acp_v1::ToolCallStatus::InProgress)
        .meta(acp_thread::meta_with_tool_name("ask_user")),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = conversation_view
        .read_with(cx, |view, cx| {
            view.active_thread().map(|r| r.read(cx).thread.clone())
        })
        .unwrap();

    thread
        .update(cx, |thread, cx| {
            thread.send_raw("List the top directories, then ask which to explore", cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();

    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id.clone())
                            .tool_call_id(tool_call_id.clone()),
                        acp_v2::ElicitationSchema::new().string("other", true),
                    ),
                    "Which directory should we explore?",
                ),
                cx,
            )
            .expect("ask_user elicitation should be accepted")
    });

    let elicitation_id = thread.read_with(cx, |thread, _| {
        thread.entries().iter().find_map(|entry| {
            if let AgentThreadEntry::Elicitation(id) = entry {
                Some(id.clone())
            } else {
                None
            }
        })
    });
    let elicitation_id = elicitation_id.expect("elicitation entry should exist");

    let other_answer = agent_client_protocol::schema::IndexMap::from([(
        "other".to_string(),
        acp_v2::ElicitationContentValue::from("delve into src"),
    )]);
    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new().content(other_answer),
            )),
            cx,
        );
    });
    response_task.await;
    cx.run_until_parked();

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::ToolCallUpdate(acp_v1::ToolCallUpdate::new(
                    acp_v1::ToolCallId::new(tool_call_id.0.clone()),
                    acp_v1::ToolCallUpdateFields::new()
                        .title("Answered: delve into src")
                        .status(acp_v1::ToolCallStatus::Completed),
                )),
                cx,
            )
            .expect("ask_user tool call should update");
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                    "I'll explore src in depth.".into(),
                )),
                cx,
            )
            .expect("follow-up assistant message should apply");
    });
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        let entries = thread.entries();
        assert_eq!(entries.len(), 4);
        assert!(matches!(entries[0], AgentThreadEntry::UserMessage(_)));
        assert!(matches!(entries[1], AgentThreadEntry::ToolCall(_)));
        assert!(matches!(entries[2], AgentThreadEntry::Elicitation(_)));
        assert!(matches!(entries[3], AgentThreadEntry::AssistantMessage(_)));
    });

    active_thread(&conversation_view, cx).update(cx, |view, cx| {
            view.scroll_to_top(cx);
            view.scroll_to_user_message_index(None, cx);
            let scroll_top = view.list_state.logical_scroll_top();
            assert_eq!(
                scroll_top.item_ix, 1,
                "scroll should land on the ask_user tool call that holds the Other answer, not the original prompt"
            );
        });
}

#[gpui::test]
async fn test_scroll_to_user_message_skips_accepted_url_elicitation(cx: &mut TestAppContext) {
    init_test(cx);

    let tool_call_id = acp_v2::ToolCallId::new("sign-in-1");
    let connection = StubAgentConnection::new();
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(
        acp_v1::ToolCall::new(
            acp_v1::ToolCallId::new(tool_call_id.0.clone()),
            "Sign in to continue",
        )
        .kind(acp_v1::ToolKind::Other)
        .status(acp_v1::ToolCallStatus::InProgress),
    )]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;

    let thread = conversation_view
        .read_with(cx, |view, cx| {
            view.active_thread().map(|r| r.read(cx).thread.clone())
        })
        .unwrap();

    thread
        .update(cx, |thread, cx| {
            thread.send_raw("Fetch my private repos", cx)
        })
        .await
        .unwrap();
    cx.run_until_parked();

    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id.clone())
                            .tool_call_id(tool_call_id.clone()),
                        acp_v2::ElicitationId::new("sign-in-url-1"),
                        "https://example.com/sign-in",
                    ),
                    "Continue in the browser",
                ),
                cx,
            )
            .expect("URL elicitation should be accepted")
    });

    let elicitation_id = thread.read_with(cx, |thread, _| {
        thread.entries().iter().find_map(|entry| {
            if let AgentThreadEntry::Elicitation(id) = entry {
                Some(id.clone())
            } else {
                None
            }
        })
    });
    let elicitation_id = elicitation_id.expect("elicitation entry should exist");

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    response_task.await;
    cx.run_until_parked();

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                    "Waiting for sign-in to finish.".into(),
                )),
                cx,
            )
            .expect("follow-up assistant message should apply");
    });
    cx.run_until_parked();

    thread.read_with(cx, |thread, _| {
        let entries = thread.entries();
        assert_eq!(entries.len(), 4);
        assert!(matches!(entries[0], AgentThreadEntry::UserMessage(_)));
        assert!(matches!(entries[1], AgentThreadEntry::ToolCall(_)));
        assert!(matches!(entries[2], AgentThreadEntry::Elicitation(_)));
        assert!(matches!(entries[3], AgentThreadEntry::AssistantMessage(_)));
        let (_, elicitation) = thread
            .elicitation(&elicitation_id)
            .expect("elicitation should be stored");
        assert!(matches!(
            elicitation.status,
            acp_thread::ElicitationStatus::Accepted
        ));
    });

    active_thread(&conversation_view, cx).update(cx, |view, cx| {
        view.scroll_to_top(cx);
        view.scroll_to_user_message_index(None, cx);
        let scroll_top = view.list_state.logical_scroll_top();
        assert_eq!(
            scroll_top.item_ix, 0,
            "consenting to open a URL is not a user answer, so scroll should land on the prompt"
        );
    });
}
