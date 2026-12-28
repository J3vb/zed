use super::*;

#[gpui::test]
async fn test_session_notices_are_live_and_independently_dismissible(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new());
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("session should be created");

    let notice_events = Rc::new(RefCell::new(0));
    let _subscription = thread.update(cx, |_, cx| {
        cx.subscribe_self({
            let notice_events = notice_events.clone();
            move |_, event, _| {
                assert!(matches!(event, AcpThreadEvent::NoticesUpdated));
                *notice_events.borrow_mut() += 1;
            }
        })
    });

    let warning = acp_v2::Notice::new(acp_v2::NoticeSeverity::Warning, "MCP server unavailable")
        .description("Continuing without it.");
    let notices = vec![
        acp_v2::Notice::new(acp_v2::NoticeSeverity::Info, "Using default configuration"),
        warning.clone(),
        warning.clone(),
        acp_v2::Notice::new(acp_v2::NoticeSeverity::Error, "Optional integration failed")
            .description("")
            .meta(acp_v2::Meta::new()),
        acp_v2::Notice::new(
            acp_v2::NoticeSeverity::Other("critical".into()),
            "Future severity",
        ),
        acp_v2::Notice::new(
            acp_v2::NoticeSeverity::Other("_custom".into()),
            "**Plain text**, not Markdown",
        )
        .meta(acp_v2::Meta::from_iter([(
            "extension".into(),
            serde_json::json!({"nested": [null, true, {"value": "retained"}]}),
        )])),
    ];

    thread.update(cx, |thread, cx| {
        for notice in &notices {
            thread.push_notice(notice.clone(), cx);
        }
        assert_eq!(
            thread.notices(),
            notices.iter().cloned().enumerate().collect::<Vec<_>>()
        );
        assert!(thread.entries().is_empty());
        assert!(thread.to_markdown(cx).is_empty());
        assert!(thread.is_draft_thread());
        assert_eq!(thread.status(), ThreadStatus::Idle);
        assert!(!thread.had_error());
        assert!(!thread.is_waiting_for_confirmation());
        assert!(thread.title().is_none());
    });
    assert_eq!(*notice_events.borrow(), notices.len());

    thread.update(cx, |thread, cx| thread.dismiss_notice(1, cx));
    assert_eq!(*notice_events.borrow(), notices.len() + 1);
    thread.read_with(cx, |thread, _| {
        assert_eq!(
            thread.notices(),
            notices
                .iter()
                .cloned()
                .enumerate()
                .filter(|(id, _)| *id != 1)
                .collect::<Vec<_>>()
        );
    });

    thread.update(cx, |thread, cx| thread.dismiss_notice(1, cx));
    assert_eq!(*notice_events.borrow(), notices.len() + 1);

    thread.update(cx, |thread, cx| {
        for notice_id in 0..notices.len() {
            thread.dismiss_notice(notice_id, cx);
        }
        assert!(thread.notices().is_empty());
        thread.push_notice(warning.clone(), cx);
        thread.dismiss_notice(1, cx);
        assert_eq!(thread.notices(), &[(notices.len(), warning)]);
        assert!(thread.entries().is_empty());
        assert!(thread.to_markdown(cx).is_empty());
    });
    assert_eq!(*notice_events.borrow(), notices.len() * 2 + 1);
}

#[gpui::test]
async fn test_session_notice_error_does_not_interrupt_prompt(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(
        FakeAgentConnection::new().on_user_message(|_, thread, mut cx| {
            async move {
                thread.update(&mut cx, |thread, cx| {
                    assert_eq!(thread.status(), ThreadStatus::Generating);
                    let history_before_notice = thread.to_markdown(cx);
                    let entry_count = thread.entries().len();
                    thread.handle_session_update(
                        acp_v1::SessionUpdate::Notice(
                            acp_v1::Notice::new(
                                acp_v1::NoticeSeverity::Error,
                                "Optional integration failed",
                            )
                            .description("Work will continue without the integration."),
                        ),
                        cx,
                    )?;
                    assert_eq!(thread.status(), ThreadStatus::Generating);
                    assert!(!thread.had_error());
                    assert_eq!(thread.entries().len(), entry_count);
                    assert_eq!(thread.to_markdown(cx), history_before_notice);
                    thread.handle_session_update(
                        acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                            "The response continues.".into(),
                        )),
                        cx,
                    )
                })??;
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
        .expect("session should be created");

    thread
        .update(cx, |thread, cx| thread.send_raw("hello", cx))
        .await
        .expect("advisory errors must not fail prompts");

    thread.read_with(cx, |thread, cx| {
        assert_eq!(thread.status(), ThreadStatus::Idle);
        assert!(!thread.had_error());
        assert_eq!(thread.notices().len(), 1);
        assert_eq!(thread.entries().len(), 2);
        assert!(thread.to_markdown(cx).contains("The response continues."));
        assert!(
            !thread
                .to_markdown(cx)
                .contains("Optional integration failed")
        );
    });
}
