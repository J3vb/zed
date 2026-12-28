use super::*;

#[test]
fn command_category_meta_round_trips() {
    // Exhaustive list of variants. The match below has no wildcard arm, so
    // adding a `CommandCategory` variant fails to compile here until it's
    // covered, keeping the `as_str`/`from_str` wire contract in sync.
    let all = [CommandCategory::Native, CommandCategory::Mcp];
    for category in all {
        match category {
            CommandCategory::Native | CommandCategory::Mcp => {}
        }
        let meta = meta_with_command_category(category);
        assert_eq!(command_category_from_meta(Some(&meta)), Some(category));
    }

    // Absent meta and unknown categories both decode to `None`.
    assert_eq!(command_category_from_meta(None), None);
    let unknown =
        acp_v1::Meta::from_iter([(COMMAND_CATEGORY_META_KEY.into(), "future-category".into())]);
    assert_eq!(command_category_from_meta(Some(&unknown)), None);
}

#[test]
fn client_user_message_id_serializes_as_string() {
    let serialized =
        serde_json::to_value(ClientUserMessageId::new()).expect("serialize client message id");
    assert!(
        serialized.is_string(),
        "expected string, got {serialized:?}"
    );

    let deserialized: ClientUserMessageId =
        serde_json::from_value(json!("client-id")).expect("deserialize client message id");
    assert_eq!(
        serde_json::to_value(deserialized).expect("serialize client message id"),
        json!("client-id")
    );
}

#[gpui::test]
async fn test_stub_prompt_action_preserves_current_values_and_propagates_errors(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(StubAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection
                .clone()
                .new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("stub session");
    let source = json!({
        "messageId": "current-response",
        "content": [{"type": "_future", "payload": {"retain": [null, 7]},
            "_meta": {"scope": "content"}}],
        "_meta": {"scope": "message"}
    });
    let message: acp_v2::AgentMessage =
        serde_json::from_value(source.clone()).expect("current message");
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("overridden legacy response".into()),
    )]);
    connection
        .set_next_prompt_action(move |thread, cx| thread.upsert_assistant_message(message, cx));
    thread
        .update(cx, |thread, cx| thread.send_raw("question", cx))
        .await
        .expect("application action completes");
    thread.read_with(cx, |thread, _| {
        let Some(AgentThreadEntry::AssistantMessage(message)) = thread.entries().last() else {
            panic!("current assistant message");
        };
        let [
            AssistantMessageChunk::Message {
                identity,
                meta,
                block,
            },
        ] = message.chunks.as_slice()
        else {
            panic!("one current message chunk");
        };
        assert_eq!(identity, &MessageIdentity::Keyed("current-response".into()));
        assert_eq!(
            serde_json::to_value(block.source_blocks()).expect("source"),
            source["content"]
        );
        assert_eq!(
            serde_json::to_value(meta).expect("message metadata"),
            source["_meta"]
        );
        assert_eq!(thread.status(), ThreadStatus::Idle);
    });

    connection.set_next_prompt_action(|_, _| anyhow::bail!("fixture update failed"));
    let error = thread
        .update(cx, |thread, cx| thread.send_raw("failure", cx))
        .await
        .expect_err("application action errors propagate");
    assert!(error.to_string().contains("fixture update failed"));

    connection.set_next_prompt_action(|_, _| anyhow::bail!("overridden application action"));
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::AgentMessageChunk(
        acp_v1::ContentChunk::new("legacy compatibility response".into()),
    )]);
    thread
        .update(cx, |thread, cx| thread.send_raw("legacy", cx))
        .await
        .expect("legacy setter replaces application action");
    thread.read_with(cx, |thread, cx| {
        assert!(
            thread
                .to_markdown(cx)
                .contains("legacy compatibility response")
        );
    });
}

#[test]
fn sandbox_authorization_details_deserialize_legacy_network_bool() {
    // Older builds persisted `network: bool`; the `alias` on
    // `network_all_hosts` must keep those details rendering as a
    // network request rather than silently dropping it.
    let details: SandboxAuthorizationDetails =
        serde_json::from_value(json!({ "network": true })).unwrap();
    assert!(details.network_all_hosts);
    assert!(details.network_hosts.is_empty());

    let details: SandboxAuthorizationDetails =
        serde_json::from_value(json!({ "network": false })).unwrap();
    assert!(!details.network_all_hosts);
}
