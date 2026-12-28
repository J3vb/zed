use super::*;

#[gpui::test]
async fn test_first_message_to_an_acp_subagent_shows_its_card(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new()
        .with_description_format(acp_thread::AgentDescriptionFormat::Markdown);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_subagent(
            root_session_id.clone(),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").title("Investigator"),
                cx,
            )
            .expect("ACP subagent")
    });
    child.update(cx, |child, cx| {
        child
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("reported state")
    });
    // Each ACP notification is applied in its own update, as here.
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    for (message_id, text) in [
        ("launch", "Check the failure"),
        ("follow-up", "Also check Windows"),
    ] {
        root.update(cx, |root, cx| {
            root.upsert_session_message(
                acp_v2::SessionMessage::new(message_id)
                    .sender_session_id(root_session_id.clone())
                    .recipient_session_id(acp_v2::SessionId::new("child"))
                    .content(vec![text.into()]),
                cx,
            )
        })
        .expect("outgoing message");
    }
    cx.run_until_parked();

    assert!(
        cx.debug_bounds("subagent-card-0").is_some(),
        "the first message to the subagent is its card"
    );
    assert!(
        cx.debug_bounds("subagent-card-1").is_none()
            && cx.debug_bounds("session-message-participant-1").is_some(),
        "a later message to the same subagent stays a row"
    );
    assert!(
        cx.debug_bounds("stop-subagent-0").is_none(),
        "a subagent that does not advertise cancel cannot be stopped"
    );

    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").description("Checks the **build**."),
                cx,
            )
            .expect("child description")
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("subagent-description-0").is_none(),
        "descriptions do not replace the card title"
    );

    let thread_view = active_thread(&conversation_view, cx);
    thread_view.update_in(cx, |view, window, cx| {
        view.toggle_search(&crate::ToggleSearch, window, cx);
    });
    cx.run_until_parked();
    let bar = thread_view
        .read_with(cx, |view, _| view.thread_search_bar.clone())
        .expect("search bar");
    bar.update_in(cx, |bar, window, cx| {
        bar.query_editor.update(cx, |editor, cx| {
            editor.set_text("check", window, cx);
        });
        bar.update_matches(window, cx);
    });
    cx.run_until_parked();
    assert_eq!(
        bar.read_with(cx, |bar, _| bar.match_count()),
        1,
        "the card does not show its message, so only the row's text matches"
    );

    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").capabilities(
                    acp_v2::SubagentSessionCapabilities::new()
                        .cancel(acp_v2::SessionCancelCapabilities::new()),
                ),
                cx,
            )
            .expect("ACP subagent")
    });
    cx.run_until_parked();
    let stop = cx
        .debug_bounds("stop-subagent-0")
        .expect("a running subagent that advertises cancel can be stopped");
    cx.simulate_click(stop.center(), gpui::Modifiers::default());
    cx.run_until_parked();
    assert_eq!(
        connection.take_cancel_calls(),
        vec![acp_v2::SessionId::new("child")],
        "stopping cancels only the subagent"
    );

    child.update(cx, |child, cx| {
        child
            .update_session_state(
                acp_v2::StateUpdate::Idle(
                    acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Cancelled),
                ),
                cx,
            )
            .expect("reported state")
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("stop-subagent-0").is_none(),
        "an idle subagent cannot be stopped"
    );
    child.read_with(cx, |child, _| {
        let card = subagent_card::SubagentCardState::from_acp_subagent(child, None);
        assert_eq!(card.status, subagent_card::SubagentStatus::Canceled);
        assert_eq!(
            card.title(Some("Own title".into())).as_ref(),
            "Investigator"
        );
    });

    // The expanded card renders the subagent's own view of the message, a row that
    // names the parent.
    child
        .update(cx, |child, cx| {
            child.upsert_session_message(
                acp_v2::SessionMessage::new("task")
                    .sender_session_id(root_session_id.clone())
                    .recipient_session_id(acp_v2::SessionId::new("child"))
                    .content(vec!["Check the failure".into()]),
                cx,
            )
        })
        .expect("incoming message");
    thread_view.update(cx, |view, cx| {
        view.entry_view_state.update(cx, |state, _| {
            state.toggle_session_message_card_expansion(&acp_v2::MessageId::new("launch"))
        });
        cx.notify();
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("subagent-card-0").is_some());
    assert!(cx.debug_bounds("subagent-description-0").is_some());
    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child")
                    .description(agent_client_protocol::schema::MaybeUndefined::Null),
                cx,
            )
            .expect("clear child description")
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("subagent-description-0").is_none());
}

#[gpui::test]
async fn test_each_linked_message_to_an_acp_subagent_is_its_own_card(cx: &mut TestAppContext) {
    use subagent_card::{SubagentCardState, SubagentEntries, SubagentStatus};

    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child_session_id = acp_v2::SessionId::new("child");
    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_subagent(
            root_session_id.clone(),
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    // Each ACP notification is applied in its own update, as here.
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    let to_child = |message_id: &str| {
        acp_v2::SessionMessage::new(message_id)
            .sender_session_id(root_session_id.clone())
            .recipient_session_id(child_session_id.clone())
            .content(vec![message_id.into()])
    };
    let delegate = |sent: &str, received: &str, cx: &mut VisualTestContext| {
        root.update(cx, |root, cx| {
            root.upsert_session_message(
                to_child(sent).recipient_message_id(acp_v2::MessageId::new(received)),
                cx,
            )
        })
        .expect("outgoing view");
        child
            .update(cx, |child, cx| {
                child.upsert_session_message(
                    to_child(received).sender_message_id(acp_v2::MessageId::new(sent)),
                    cx,
                )
            })
            .expect("incoming view");
    };
    let report = |state: acp_v2::StateUpdate, cx: &mut VisualTestContext| {
        child
            .update(cx, |child, cx| child.update_session_state(state, cx))
            .expect("reported state");
    };
    let running = || acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new());
    // Long enough that the subagent's view overflows, so its scroll position shows.
    let long_text = vec!["Working"; 40].join("\n\n");
    let work = |message_id: &str, cx: &mut VisualTestContext| {
        child
            .update(cx, |child, cx| {
                child.upsert_assistant_message(
                    acp_v2::AgentMessage::new(message_id).content(vec![long_text.as_str().into()]),
                    cx,
                )
            })
            .expect("subagent work");
    };
    let cards = |cx: &mut VisualTestContext| {
        root.read_with(cx, |root, cx| {
            root.entries()
                .iter()
                .enumerate()
                .map(|(entry_ix, entry)| {
                    let AgentThreadEntry::SessionMessage(message) = entry else {
                        panic!("expected session messages, got {entry:?}");
                    };
                    subagent_card::acp_subagent_card(root, entry_ix, message, cx).map(|card| {
                        let state = SubagentCardState::from_acp_subagent(
                            card.subagent.read(cx),
                            card.entries,
                        );
                        (card.entries, state.status)
                    })
                })
                .collect::<Vec<_>>()
        })
    };
    let entries = |start, end| Some(SubagentEntries { start, end });

    delegate("launch", "task-1", cx);
    report(running(), cx);
    work("work-1", cx);
    // The second message arrives while the subagent still works on the first.
    delegate("follow-up", "task-2", cx);
    work("work-2", cx);
    assert_eq!(
        cards(cx),
        vec![
            Some((entries(0, Some(1)), SubagentStatus::Running)),
            Some((entries(2, None), SubagentStatus::Running)),
        ],
        "each message covers its part of the subagent, and an earlier one without an \
             outcome yet shows the current state"
    );

    report(
        acp_v2::StateUpdate::Idle(
            acp_v2::IdleStateUpdate::new().stop_reason(acp_v2::StopReason::Refusal),
        ),
        cx,
    );
    delegate("retry", "task-3", cx);
    report(running(), cx);
    // A later message the subagent's view does not link to stays a row.
    root.update(cx, |root, cx| {
        root.upsert_session_message(to_child("unlinked"), cx)
    })
    .expect("outgoing view");
    assert_eq!(
        cards(cx),
        vec![
            Some((entries(0, Some(1)), SubagentStatus::Failed)),
            Some((entries(2, Some(3)), SubagentStatus::Failed)),
            Some((entries(4, None), SubagentStatus::Running)),
            None,
        ],
        "an earlier message shows the first outcome after it"
    );

    cx.run_until_parked();
    for selector in ["subagent-card-0", "subagent-card-1", "subagent-card-2"] {
        assert!(cx.debug_bounds(selector).is_some(), "{selector}");
    }
    assert!(
        cx.debug_bounds("subagent-card-3").is_none()
            && cx.debug_bounds("session-message-participant-3").is_some(),
        "the unlinked message is drawn as a row"
    );

    let parent_view = active_thread(&conversation_view, cx);
    let child_view = conversation_view
        .read_with(cx, |view, _| view.thread_view(&child_session_id))
        .expect("subagent view");
    let child_scroll_top = |cx: &mut VisualTestContext| {
        child_view.read_with(cx, |view, _| view.list_state.logical_scroll_top())
    };
    let open_fullscreen = |message_id: &str, selector: &'static str, cx: &mut VisualTestContext| {
        conversation_view.update_in(cx, |view, window, cx| {
            view.navigate_to_thread(root_session_id.clone(), window, cx)
        });
        parent_view.update(cx, |view, cx| {
            view.entry_view_state.update(cx, |state, _| {
                if !state.is_session_message_card_expanded(&acp_v2::MessageId::new(message_id)) {
                    state
                        .toggle_session_message_card_expansion(&acp_v2::MessageId::new(message_id));
                }
            });
            cx.notify();
        });
        cx.run_until_parked();
        let toggle = cx.debug_bounds(selector).expect("full screen button");
        cx.simulate_click(toggle.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        assert_eq!(active_thread(&conversation_view, cx), child_view);
    };

    child_view.update(cx, |view, cx| view.scroll_to_entry(4, cx));
    open_fullscreen("follow-up", "subagent-fullscreen-1", cx);
    assert_eq!(
        child_scroll_top(cx).item_ix,
        2,
        "a stopped card opens at the start of its part"
    );

    child_view.update(cx, |view, cx| view.scroll_to_entry(3, cx));
    open_fullscreen("retry", "subagent-fullscreen-2", cx);
    assert_eq!(
        child_scroll_top(cx).item_ix,
        3,
        "a running card leaves the subagent where it was"
    );
}

#[gpui::test]
async fn test_acp_subagent_titlebar_stops_only_with_cancel(cx: &mut TestAppContext) {
    init_test(cx);
    let connection = StubAgentConnection::new();
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection.clone()), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let root = active_thread(&conversation_view, cx).read_with(cx, |view, _| view.thread.clone());
    let root_session_id = root.read_with(cx, |thread, _| thread.session_id().clone());
    let child = conversation_view.update(cx, |view, cx| {
        create_test_acp_subagent(
            root_session_id,
            "child",
            Rc::new(connection.clone()),
            view.project.clone(),
            cx,
        )
    });
    child.update(cx, |child, cx| {
        child
            .update_session_state(
                acp_v2::StateUpdate::Running(acp_v2::RunningStateUpdate::new()),
                cx,
            )
            .expect("reported state")
    });
    root.update(cx, |root, cx| root.register_subagent(child.clone(), cx));
    cx.run_until_parked();
    conversation_view.update_in(cx, |view, window, cx| {
        view.navigate_to_thread(acp_v2::SessionId::new("child"), window, cx)
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("subagent-titlebar-stop").is_none(),
        "a running subagent that does not advertise cancel cannot be stopped"
    );

    child.update(cx, |child, cx| {
        child
            .update_subagent_association(
                &acp_v2::SubagentUpdate::new("child").capabilities(
                    acp_v2::SubagentSessionCapabilities::new()
                        .cancel(acp_v2::SessionCancelCapabilities::new()),
                ),
                cx,
            )
            .expect("ACP subagent")
    });
    cx.run_until_parked();
    assert!(cx.debug_bounds("subagent-titlebar-stop").is_some());
}
