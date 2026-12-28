use super::*;

#[gpui::test]
async fn test_fork_cursor_at_end_is_the_latest_one_after_the_last_entity(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let fork = || acp_v2::CursorCapabilities::new().fork(acp_v2::CursorForkCapabilities::new());
    let reply = |position| {
        acp_v2::CursorAnchor::AgentMessage(acp_v2::CursorMessageAnchor::new("reply", position))
    };
    thread.update(cx, |thread, cx| {
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("reply").content(vec!["Hello".into()]),
                cx,
            )
            .expect("reply");
        for update in [
            acp_v2::CursorUpdate::new("first-end")
                .capabilities(fork())
                .anchor(reply(acp_v2::CursorAnchorPosition::After)),
            acp_v2::CursorUpdate::new("second-end")
                .capabilities(fork())
                .anchor(reply(acp_v2::CursorAnchorPosition::After)),
            acp_v2::CursorUpdate::new("not-forkable")
                .anchor(reply(acp_v2::CursorAnchorPosition::After)),
            acp_v2::CursorUpdate::new("before-reply")
                .capabilities(fork())
                .anchor(reply(acp_v2::CursorAnchorPosition::Before)),
        ] {
            thread.apply_cursor_update(update, cx);
        }
        assert_eq!(thread.fork_cursor_at_end(), Some("second-end".into()));

        thread.apply_cursor_update(
            acp_v2::CursorUpdate::new("second-end").capabilities(MaybeUndefined::Null),
            cx,
        );
        assert_eq!(thread.fork_cursor_at_end(), Some("first-end".into()));

        // The agent has not echoed this prompt with an ID, so no cursor lies after it.
        thread.push_user_content_block(None, "Next".into(), cx);
        assert_eq!(thread.fork_cursor_at_end(), None);
    });
}

#[gpui::test]
async fn test_agent_rewind_inside_an_assistant_entry(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let terminal = |id| acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new(id));
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("earlier").content(vec![terminal("shared")]),
                cx,
            )
            .expect("earlier tool");
        thread
            .upsert_assistant_message(
                acp_v2::AgentMessage::new("reply").content(vec!["Keep".into()]),
                cx,
            )
            .expect("reply");
        let after_reply = acp_v2::CursorAnchor::AgentMessage(acp_v2::CursorMessageAnchor::new(
            "reply",
            acp_v2::CursorAnchorPosition::After,
        ));
        let fork = acp_v2::CursorCapabilities::new().fork(acp_v2::CursorForkCapabilities::new());
        thread.apply_cursor_update(
            acp_v2::CursorUpdate::new("keep")
                .anchor(after_reply.clone())
                .capabilities(fork.clone()),
            cx,
        );
        thread.apply_cursor_update(acp_v2::CursorUpdate::new("undo").anchor(after_reply), cx);
        thread
            .upsert_thought(
                acp_v2::AgentThought::new("reply").content(vec!["Remove".into()]),
                cx,
            )
            .expect("thought with the same ID");
        thread.apply_cursor_update(
            acp_v2::CursorUpdate::new("discard")
                .anchor(acp_v2::CursorAnchor::AgentThought(
                    acp_v2::CursorMessageAnchor::new("reply", acp_v2::CursorAnchorPosition::After),
                ))
                .capabilities(fork),
            cx,
        );
        assert_eq!(thread.fork_cursor_at_end(), Some("discard".into()));
        thread
            .upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("later")
                    .content(vec![terminal("shared"), terminal("later")]),
                cx,
            )
            .expect("later tool");
        thread.upsert_context_compaction_update(acp_v2::CompactionUpdate::new("compact"), cx);
        thread
            .apply_session_rewound("undo".into(), cx)
            .expect("agent-initiated rewind");
        let [
            AgentThreadEntry::ToolCall(_),
            AgentThreadEntry::AssistantMessage(message),
        ] = thread.entries()
        else {
            panic!("expected the earlier tool and part of the assistant message");
        };
        assert_eq!(message.chunks.len(), 1);
        assert_eq!(thread.fork_cursor_at_end(), Some("keep".into()));
        assert!(thread.terminal("shared".into()).is_ok());
        assert!(thread.terminal("later".into()).is_err());
        for id in ["undo", "discard"] {
            assert!(thread.apply_session_rewound(id.into(), cx).is_err());
        }
        assert_eq!(thread.entries().len(), 2);
    });
}
