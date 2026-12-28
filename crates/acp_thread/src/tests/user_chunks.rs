use super::*;

#[gpui::test]
async fn test_push_user_content_block(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    // Test creating a new user message
    thread.update(cx, |thread, cx| {
        thread.push_user_content_block(None, "Hello, ".into(), cx);
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 1);
        if let AgentThreadEntry::UserMessage(user_msg) = &thread.entries[0] {
            assert_eq!(user_msg.identity, MessageIdentity::Legacy(None));
            assert_eq!(user_msg.client_id, None);
            assert_eq!(user_msg.content.to_markdown(cx), "Hello, ");
        } else {
            panic!("Expected UserMessage");
        }
    });

    // Test appending to existing user message
    let message_1_id = ClientUserMessageId::new();
    thread.update(cx, |thread, cx| {
        thread.push_user_content_block(Some(message_1_id.clone()), "world!".into(), cx);
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 1);
        if let AgentThreadEntry::UserMessage(user_msg) = &thread.entries[0] {
            assert_eq!(user_msg.identity, MessageIdentity::Legacy(None));
            assert_eq!(user_msg.client_id, Some(message_1_id));
            assert_eq!(user_msg.content.to_markdown(cx), "Hello, world!");
        } else {
            panic!("Expected UserMessage");
        }
    });

    // Test creating new user message after assistant message
    thread.update(cx, |thread, cx| {
        thread.push_assistant_content_block("Assistant response".into(), false, cx);
    });

    let message_2_id = ClientUserMessageId::new();
    thread.update(cx, |thread, cx| {
        thread.push_user_content_block(Some(message_2_id.clone()), "New user message".into(), cx);
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 3);
        if let AgentThreadEntry::UserMessage(user_msg) = &thread.entries[2] {
            assert_eq!(user_msg.identity, MessageIdentity::Legacy(None));
            assert_eq!(user_msg.client_id, Some(message_2_id));
            assert_eq!(user_msg.content.to_markdown(cx), "New user message");
        } else {
            panic!("Expected UserMessage at index 2");
        }
    });
}

#[gpui::test]
async fn test_unsupported_legacy_prompt_preserves_running_turn(cx: &mut TestAppContext) {
    init_test(cx);
    let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
    let connection = Rc::new(StubAgentConnection::new().with_retry());
    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("legacy session");
    let complete = connection.defer_next_prompt_response();
    let running = thread.update(cx, |thread, cx| {
        thread.send(vec!["keep running".into()], cx)
    });
    cx.run_until_parked();
    let before = thread.read_with(cx, |thread, _| {
        assert_eq!(thread.status(), ThreadStatus::Generating);
        (
            thread.turn_id,
            thread.entries.len(),
            thread.activity_generation(),
        )
    });
    assert!(thread.read_with(cx, |thread, cx| thread.can_retry(cx)));

    let source = vec![acp_v2::ContentBlock::Other(acp_v2::OtherContentBlock::new(
        "_future",
        AcpIndexMap::from([("payload".into(), json!({"private": [null, true]}))]),
    ))];
    let rejected = thread.update(cx, |thread, cx| thread.send(source.clone(), cx));
    let rejected_id = rejected.id;
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.status(), ThreadStatus::Generating);
        assert_eq!(
            (
                thread.turn_id,
                thread.entries.len(),
                thread.activity_generation()
            ),
            before
        );
        let record = thread.submission(rejected_id).expect("rejected submission");
        assert_eq!(record.content.as_ref(), source.as_slice());
        assert!(matches!(record.state, SubmissionState::Failed(_)));
    });
    assert!(rejected.await.is_err());
    assert!(!thread.read_with(cx, |thread, cx| thread.can_retry(cx)));
    let retry = thread.update(cx, |thread, cx| thread.retry(cx));
    let retry_id = retry.id;
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            (
                thread.turn_id,
                thread.entries.len(),
                thread.activity_generation()
            ),
            before
        );
        let record = thread.submission(retry_id).expect("rejected retry");
        assert_eq!(record.content.as_ref(), source.as_slice());
        assert!(matches!(record.state, SubmissionState::Failed(_)));
    });
    assert!(retry.await.is_err());
    complete
        .send(Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn)))
        .expect("the original turn must still be pending");
    assert!(matches!(
        running.await.expect("original turn completes"),
        Some(SubmissionResponse::LegacyCompleted(_))
    ));
}

#[gpui::test]
async fn test_user_message_chunks_use_protocol_message_id_boundaries(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("First ".into()).message_id("msg_user_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("message".into()).message_id("msg_user_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("Second message".into()).message_id("msg_user_2"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("Echo".into()).message_id("msg_user_3"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("Echo".into()).message_id("msg_user_3"),
                ),
                cx,
            )
            .unwrap();
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 3);

        let AgentThreadEntry::UserMessage(first_message) = &thread.entries[0] else {
            panic!("expected first entry to be a user message")
        };
        assert_eq!(first_message.content.to_markdown(cx), "First message");
        assert_eq!(
            first_message.identity,
            MessageIdentity::Legacy(Some("msg_user_1".into()))
        );

        let AgentThreadEntry::UserMessage(second_message) = &thread.entries[1] else {
            panic!("expected second entry to be a user message")
        };
        assert_eq!(second_message.content.to_markdown(cx), "Second message");
        assert_eq!(
            second_message.identity,
            MessageIdentity::Legacy(Some("msg_user_2".into()))
        );

        let AgentThreadEntry::UserMessage(third_message) = &thread.entries[2] else {
            panic!("expected third entry to be a user message")
        };
        assert_eq!(third_message.content.to_markdown(cx), "EchoEcho");
        assert_eq!(
            third_message.identity,
            MessageIdentity::Legacy(Some("msg_user_3".into()))
        );
    });
}

#[gpui::test]
async fn test_protocol_user_chunk_does_not_merge_into_optimistic_prompt(
    cx: &mut gpui::TestAppContext,
) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    thread.update(cx, |thread, cx| {
        thread.push_user_content_block_with_protocol_id(
            None,
            true,
            None,
            "Typed prompt".into(),
            false,
            cx,
        );
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UserMessageChunk(
                    acp_v1::ContentChunk::new("Agent user chunk".into())
                        .message_id("agent_user_chunk"),
                ),
                cx,
            )
            .unwrap();
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 2);

        let AgentThreadEntry::UserMessage(optimistic_message) = &thread.entries[0] else {
            panic!("expected first entry to be optimistic user message")
        };
        assert!(optimistic_message.is_optimistic);
        assert_eq!(optimistic_message.content.to_markdown(cx), "Typed prompt");
        assert_eq!(optimistic_message.identity, MessageIdentity::Legacy(None));
        assert!(optimistic_message.client_id.is_none());

        let AgentThreadEntry::UserMessage(agent_message) = &thread.entries[1] else {
            panic!("expected second entry to be protocol user chunk")
        };
        assert!(!agent_message.is_optimistic);
        assert_eq!(agent_message.content.to_markdown(cx), "Agent user chunk");
        assert_eq!(
            agent_message.identity,
            MessageIdentity::Legacy(Some("agent_user_chunk".into()))
        );
    });
}
