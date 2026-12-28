use super::*;

#[gpui::test]
async fn test_session_messages_patch_participants_and_references_and_convert_from_v1(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        thread
            .append_session_message_chunk(
                acp_v2::SessionMessageChunk::new("task", "Start by ".into()),
                cx,
            )
            .expect("a message can start with a chunk and no participants");
        thread
            .upsert_session_message(
                acp_v2::SessionMessage::new("task")
                    .sender_session_id(acp_v2::SessionId::new("parent"))
                    .recipient_session_id(acp_v2::SessionId::new("child")),
                cx,
            )
            .expect("participants can arrive later");
        thread
            .append_session_message_chunk(
                acp_v2::SessionMessageChunk::new("task", "reproducing".into()),
                cx,
            )
            .expect("a chunk appends content");
        thread
            .upsert_session_message(
                acp_v2::SessionMessage::new("task")
                    .sender_session_id(acp_v2::SessionId::new("other")),
                cx,
            )
            .expect("a reported participant replaces the known one");
        thread
            .upsert_session_message(
                acp_v2::SessionMessage::new("task").recipient_session_id(MaybeUndefined::Null),
                cx,
            )
            .expect("null clears a participant");
        thread
            .upsert_session_message(
                acp_v2::SessionMessage::new("task")
                    .sender_message_id(acp_v2::MessageId::new("sent"))
                    .recipient_message_id(acp_v2::MessageId::new("received")),
                cx,
            )
            .expect("references can arrive after the message started");
        thread
            .upsert_session_message(acp_v2::SessionMessage::new("task"), cx)
            .expect("an update without references keeps them");
        thread
            .upsert_session_message(
                acp_v2::SessionMessage::new("task")
                    .sender_message_id(MaybeUndefined::Null)
                    .recipient_message_id(acp_v2::MessageId::new("replaced")),
                cx,
            )
            .expect("null clears a reference, and a value replaces it");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("task").content(vec!["answer".into()]),
                cx,
            )
            .expect("assistant messages have their own ID space");

        let [
            AgentThreadEntry::SessionMessage(message),
            AgentThreadEntry::AssistantMessage(_),
        ] = thread.entries()
        else {
            panic!("expected a session message, then an assistant message");
        };
        assert_eq!(message.identity, MessageIdentity::Keyed("task".into()));
        assert_eq!(message.sender_session_id, Some("other".into()));
        assert_eq!(message.recipient_session_id, None);
        assert_eq!(message.sender_message_id, None);
        assert_eq!(message.recipient_message_id, Some("replaced".into()));
        assert_eq!(
            message.content.source_blocks(),
            &["Start by ".into(), "reproducing".into()]
        );
    });

    // v1 replaces message metadata where v2 patches it by key.
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        for update in [
            json!({
                "sessionUpdate": "session_message",
                "messageId": "reply",
                "senderSessionId": "child",
                "content": [{"type": "text", "text": "Done"}],
                "_meta": {"first": true},
            }),
            json!({
                "sessionUpdate": "session_message",
                "messageId": "reply",
                "recipientSessionId": "parent",
                "senderMessageId": "sent",
                "_meta": {"second": true},
            }),
            json!({
                "sessionUpdate": "session_message_chunk",
                "messageId": "reply",
                "senderSessionId": "other",
                "content": {"type": "text", "text": " now"},
                "_meta": {"chunk": true},
            }),
        ] {
            thread
                .handle_session_update(serde_json::from_value(update).expect("v1 update"), cx)
                .expect("v1 session message");
        }
        let [AgentThreadEntry::SessionMessage(message)] = thread.entries() else {
            panic!("expected one session message");
        };
        assert_eq!(message.sender_session_id, Some("child".into()));
        assert_eq!(message.recipient_session_id, Some("parent".into()));
        assert_eq!(message.sender_message_id, Some("sent".into()));
        assert_eq!(
            message.meta,
            Some(acp_v2::Meta::from_iter([("second".into(), json!(true))]))
        );
        assert_eq!(
            message.content.source_blocks(),
            &["Done".into(), " now".into()]
        );
    });
}

#[test]
fn session_message_side_follows_the_transcripts_own_session() {
    let own = acp_v2::SessionId::new("own");
    let other = acp_v2::SessionId::new("other");
    for (sender, recipient, expected) in [
        (
            Some("own"),
            Some("other"),
            SessionMessageSide::Outgoing {
                recipient: Some(&other),
            },
        ),
        (
            Some("own"),
            None,
            SessionMessageSide::Outgoing { recipient: None },
        ),
        (
            Some("other"),
            Some("own"),
            SessionMessageSide::Incoming {
                sender: Some(&other),
            },
        ),
        (
            None,
            Some("own"),
            SessionMessageSide::Incoming { sender: None },
        ),
        (
            Some("other"),
            None,
            SessionMessageSide::Incoming {
                sender: Some(&other),
            },
        ),
        (
            None,
            Some("other"),
            SessionMessageSide::Outgoing {
                recipient: Some(&other),
            },
        ),
        (None, None, SessionMessageSide::Unknown),
    ] {
        let message = SessionMessage {
            identity: MessageIdentity::Keyed("message".into()),
            sender_session_id: sender.map(acp_v2::SessionId::new),
            recipient_session_id: recipient.map(acp_v2::SessionId::new),
            sender_message_id: None,
            recipient_message_id: None,
            meta: None,
            content: MessageContent::default(),
        };
        assert_eq!(message.side(&own), expected, "{sender:?} -> {recipient:?}");
    }
}

#[gpui::test]
async fn test_linked_session_message_follows_references(cx: &mut TestAppContext) {
    init_test(cx);
    let parent = new_test_thread(cx).await;
    let child = new_test_thread(cx).await;
    let parent_id = parent.read_with(cx, |thread, _| thread.session_id().clone());
    let child_id = child.read_with(cx, |thread, _| thread.session_id().clone());
    assert_ne!(parent_id, child_id);
    let send =
        |thread: &Entity<AcpThread>, message: acp_v2::SessionMessage, cx: &mut TestAppContext| {
            thread.update(cx, |thread, cx| {
                thread
                    .upsert_session_message(message.content(vec!["text".into()]), cx)
                    .expect("session message")
            });
        };
    // Both views of a message from the parent to the child have the same participants.
    let to_child = |message_id: &str| {
        acp_v2::SessionMessage::new(message_id)
            .sender_session_id(parent_id.clone())
            .recipient_session_id(child_id.clone())
    };

    // Both views name each other.
    send(
        &parent,
        to_child("out-1").recipient_message_id(acp_v2::MessageId::new("in-1")),
        cx,
    );
    send(
        &child,
        to_child("in-1").sender_message_id(acp_v2::MessageId::new("out-1")),
        cx,
    );
    // Only the incoming view names the outgoing one.
    send(&parent, to_child("out-2"), cx);
    send(
        &child,
        to_child("in-2").sender_message_id(acp_v2::MessageId::new("out-2")),
        cx,
    );
    // The incoming view names another message.
    send(
        &parent,
        to_child("out-3").recipient_message_id(acp_v2::MessageId::new("in-3")),
        cx,
    );
    send(
        &child,
        to_child("in-3").sender_message_id(acp_v2::MessageId::new("out-other")),
        cx,
    );
    // The referenced view has not arrived yet.
    send(
        &parent,
        to_child("out-4").recipient_message_id(acp_v2::MessageId::new("in-4")),
        cx,
    );
    // A reference back from a view with no known sender is a message ID in an unknown
    // transcript.
    send(&parent, to_child("out-5"), cx);
    send(
        &child,
        acp_v2::SessionMessage::new("in-5").sender_message_id(acp_v2::MessageId::new("out-5")),
        cx,
    );
    // A message to another session.
    send(
        &parent,
        acp_v2::SessionMessage::new("out-6")
            .sender_session_id(parent_id.clone())
            .recipient_session_id(acp_v2::SessionId::new("other-child"))
            .recipient_message_id(acp_v2::MessageId::new("in-1")),
        cx,
    );

    let linked = |from: &Entity<AcpThread>,
                  message_id: &str,
                  to: &Entity<AcpThread>,
                  cx: &mut TestAppContext| {
        let from = from.read_with(cx, |thread, _| thread.session_id().clone());
        let message_ix = |thread: &AcpThread, message_id: &str| {
            thread.entries().iter().position(|entry| {
                matches!(
                    entry,
                    AgentThreadEntry::SessionMessage(message)
                        if message.identity == MessageIdentity::Keyed(message_id.into())
                )
            })
        };
        let source = if from == parent_id { &parent } else { &child };
        source.read_with(cx, |source, cx| {
            let entry_ix = message_ix(source, message_id).expect("message");
            let Some(AgentThreadEntry::SessionMessage(message)) = source.entries().get(entry_ix)
            else {
                panic!("expected a session message");
            };
            let target = to.read(cx);
            target
                .linked_session_message(message, &from)
                .map(|linked_ix| match target.entries().get(linked_ix) {
                    Some(AgentThreadEntry::SessionMessage(view)) => match &view.identity {
                        MessageIdentity::Keyed(id) => id.to_string(),
                        other => panic!("unexpected identity {other:?}"),
                    },
                    other => panic!("expected a session message, got {other:?}"),
                })
        })
    };
    for (message_id, expected) in [
        ("out-1", Some("in-1")),
        ("out-2", Some("in-2")),
        ("out-3", None),
        ("out-4", None),
        ("out-5", None),
        ("out-6", None),
    ] {
        assert_eq!(
            linked(&parent, message_id, &child, cx).as_deref(),
            expected,
            "{message_id}"
        );
    }
    for (message_id, expected) in [
        ("in-1", Some("out-1")),
        ("in-2", Some("out-2")),
        ("in-3", None),
    ] {
        assert_eq!(
            linked(&child, message_id, &parent, cx).as_deref(),
            expected,
            "{message_id}"
        );
    }

    send(&child, to_child("in-4"), cx);
    assert_eq!(
        linked(&parent, "out-4", &child, cx).as_deref(),
        Some("in-4"),
        "a referenced view links once it arrives"
    );
}
