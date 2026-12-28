use super::*;

#[gpui::test]
async fn test_assistant_chunks_use_protocol_message_id_boundaries(cx: &mut gpui::TestAppContext) {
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
                acp_v1::SessionUpdate::AgentThoughtChunk(
                    acp_v1::ContentChunk::new("Thinking ".into()).message_id("msg_thought_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentThoughtChunk(
                    acp_v1::ContentChunk::new("hard".into()).message_id("msg_thought_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentThoughtChunk(
                    acp_v1::ContentChunk::new("A separate thought".into())
                        .message_id("msg_thought_2"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(
                    acp_v1::ContentChunk::new("Answer ".into()).message_id("msg_agent_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(
                    acp_v1::ContentChunk::new("done".into()).message_id("msg_agent_1"),
                ),
                cx,
            )
            .unwrap();
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(
                    acp_v1::ContentChunk::new("Follow-up".into()).message_id("msg_agent_2"),
                ),
                cx,
            )
            .unwrap();
    });

    thread.update(cx, |thread, cx| {
        assert_eq!(thread.entries.len(), 1);
        let AgentThreadEntry::AssistantMessage(message) = &thread.entries[0] else {
            panic!("expected assistant entry")
        };
        assert_eq!(message.chunks.len(), 4);

        let AssistantMessageChunk::Thought {
            identity, block, ..
        } = &message.chunks[0]
        else {
            panic!("expected first chunk to be a thought")
        };
        assert_eq!(block.to_markdown(cx), "Thinking hard");
        assert_eq!(
            identity,
            &MessageIdentity::Legacy(Some("msg_thought_1".into()))
        );

        let AssistantMessageChunk::Thought {
            identity, block, ..
        } = &message.chunks[1]
        else {
            panic!("expected second chunk to be a thought")
        };
        assert_eq!(block.to_markdown(cx), "A separate thought");
        assert_eq!(
            identity,
            &MessageIdentity::Legacy(Some("msg_thought_2".into()))
        );

        let AssistantMessageChunk::Message {
            identity, block, ..
        } = &message.chunks[2]
        else {
            panic!("expected third chunk to be a message")
        };
        assert_eq!(block.to_markdown(cx), "Answer done");
        assert_eq!(
            identity,
            &MessageIdentity::Legacy(Some("msg_agent_1".into()))
        );

        let AssistantMessageChunk::Message {
            identity, block, ..
        } = &message.chunks[3]
        else {
            panic!("expected fourth chunk to be a message")
        };
        assert_eq!(block.to_markdown(cx), "Follow-up");
        assert_eq!(
            identity,
            &MessageIdentity::Legacy(Some("msg_agent_2".into()))
        );
    });
}

#[gpui::test]
async fn test_thinking_concatenation(cx: &mut gpui::TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(
        FakeAgentConnection::new().on_user_message(|_, thread, mut cx| {
            async move {
                thread.update(&mut cx, |thread, cx| {
                    thread
                        .handle_session_update(
                            acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk::new(
                                "Thinking ".into(),
                            )),
                            cx,
                        )
                        .unwrap();
                    thread
                        .handle_session_update(
                            acp_v1::SessionUpdate::AgentThoughtChunk(acp_v1::ContentChunk::new(
                                "hard!".into(),
                            )),
                            cx,
                        )
                        .unwrap();
                })?;
                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
            }
            .boxed_local()
        }),
    );

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    thread
        .update(cx, |thread, cx| thread.send_raw("Hello from Zed!", cx))
        .await
        .unwrap();

    let output = thread.read_with(cx, |thread, cx| thread.to_markdown(cx));
    assert_eq!(
        output,
        indoc! {r#"
            ## User

            Hello from Zed!

            ## Assistant

            <thinking>
            Thinking hard!
            </thinking>

            "#}
    );
}
