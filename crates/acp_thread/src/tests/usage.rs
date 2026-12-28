use super::*;

#[gpui::test]
async fn usage_metadata_patches_only_its_own_record(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        for (patch, expected) in [
            (
                json!({
                    "_meta": {"kept": true, "removed": 1, "nested": {"old": 1}},
                    "cost": {"amount": 1, "currency": "USD", "_meta": {"billed": true}}
                }),
                json!({"kept": true, "removed": 1, "nested": {"old": 1}}),
            ),
            (
                json!({"_meta": {"removed": null, "nested": {"new": 2}}}),
                json!({"kept": true, "nested": {"new": 2}}),
            ),
            (json!({}), json!({"kept": true, "nested": {"new": 2}})),
            (json!({"_meta": null}), json!(null)),
        ] {
            thread.update_usage(serde_json::from_value(patch).expect("usage update"), cx);
            assert!(thread.token_usage().is_none());
            assert_eq!(
                serde_json::to_value(&thread.usage_meta).expect("usage metadata"),
                expected
            );
            assert_eq!(
                serde_json::to_value(&thread.cost().expect("cost").meta).expect("cost metadata"),
                json!({"billed": true})
            );
        }
    });
}

#[gpui::test]
async fn test_usage_update_populates_token_usage_and_cost(cx: &mut TestAppContext) {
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
                acp_v1::SessionUpdate::UsageUpdate(
                    acp_v1::UsageUpdate::new(5000, 10000).cost(acp_v1::Cost::new(0.42, "USD")),
                ),
                cx,
            )
            .unwrap();
    });

    thread.read_with(cx, |thread, _| {
        let usage = thread.token_usage().expect("token_usage should be set");
        assert_eq!(usage.max_tokens, Some(10000));
        assert_eq!(usage.used_tokens, Some(5000));

        let cost = thread.cost().expect("cost should be set");
        assert!((cost.amount - 0.42).abs() < f64::EPSILON);
        assert_eq!(cost.currency.as_ref(), "USD");
    });
}

#[gpui::test]
async fn test_context_compaction_preserves_token_usage(cx: &mut TestAppContext) {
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
                acp_v1::SessionUpdate::UsageUpdate(
                    acp_v1::UsageUpdate::new(5000, 10000).cost(acp_v1::Cost::new(0.42, "USD")),
                ),
                cx,
            )
            .unwrap();

        thread.push_context_compaction(
            ContextCompaction {
                id: ContextCompactionId("compaction-1".into()),
                status: ContextCompactionStatus::InProgress,
                error: None,
                summary: MessageContent::default(),
                meta: None,
            },
            cx,
        );
    });

    thread.read_with(cx, |thread, _| {
        let usage = thread
            .token_usage()
            .expect("context compaction should not clear token usage on its own");
        assert_eq!(usage.used_tokens, Some(5000));
        assert_eq!(usage.max_tokens, Some(10000));

        let cost = thread
            .cost()
            .expect("context compaction should not clear cost on its own");
        assert!((cost.amount - 0.42).abs() < f64::EPSILON);
    });

    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UsageUpdate(acp_v1::UsageUpdate::new(1000, 10000)),
                cx,
            )
            .unwrap();
    });

    thread.read_with(cx, |thread, _| {
        let usage = thread
            .token_usage()
            .expect("token_usage should be restored by the next usage update");
        assert_eq!(usage.used_tokens, Some(1000));
        assert_eq!(usage.max_tokens, Some(10000));
    });
}

#[gpui::test]
async fn test_usage_update_without_cost_preserves_existing_cost(cx: &mut TestAppContext) {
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
                acp_v1::SessionUpdate::UsageUpdate(
                    acp_v1::UsageUpdate::new(1000, 10000).cost(acp_v1::Cost::new(0.10, "USD")),
                ),
                cx,
            )
            .unwrap();

        thread
            .handle_session_update(
                acp_v1::SessionUpdate::UsageUpdate(acp_v1::UsageUpdate::new(2000, 10000)),
                cx,
            )
            .unwrap();
    });

    thread.read_with(cx, |thread, _| {
        let usage = thread.token_usage().expect("token_usage should be set");
        assert_eq!(usage.used_tokens, Some(2000));

        let cost = thread.cost().expect("cost should be preserved");
        assert!((cost.amount - 0.10).abs() < f64::EPSILON);
    });
}

#[gpui::test]
async fn test_token_usage_does_not_clobber_session_usage(cx: &mut TestAppContext) {
    init_test(cx);

    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let connection = Rc::new(FakeAgentConnection::new().on_user_message(
        move |_, thread, mut cx| {
            async move {
                thread.update(&mut cx, |thread, cx| {
                    thread
                        .handle_session_update(
                            acp_v1::SessionUpdate::UsageUpdate(
                                acp_v1::UsageUpdate::new(3000, 10000)
                                    .cost(acp_v1::Cost::new(0.05, "EUR"))
                                    .cumulative_usage(acp_v1::CumulativeUsage::new(
                                        acp_v1::Usage::new(900),
                                    )),
                            ),
                            cx,
                        )
                        .unwrap();
                    for output_tokens in [100, 200] {
                        thread
                            .handle_session_update(
                                acp_v1::SessionUpdate::TokenUsage(acp_v1::TokenUsage::new(
                                    acp_v1::Usage::new(500).output_tokens(output_tokens),
                                )),
                                cx,
                            )
                            .unwrap();
                    }
                })?;
                Ok(acp_v1::PromptResponse::new(acp_v1::StopReason::EndTurn))
            }
            .boxed_local()
        },
    ));

    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .unwrap();

    let output_tokens = Rc::new(RefCell::new(0));
    cx.update({
        let output_tokens = output_tokens.clone();
        |cx| {
            cx.subscribe(&thread, move |_, event, _| {
                if let AcpThreadEvent::TokenUsageUpdated(OutputTokensUpdate::Add {
                    output_tokens: added,
                    ..
                }) = event
                {
                    *output_tokens.borrow_mut() += added;
                }
            })
            .detach();
        }
    });

    thread
        .update(cx, |thread, cx| thread.send_raw("hello", cx))
        .await
        .unwrap();
    assert_eq!(*output_tokens.borrow(), 300, "each report adds new tokens");

    thread.read_with(cx, |thread, _| {
        let usage = thread.token_usage().expect("token_usage should be set");
        assert_eq!(usage.max_tokens, Some(10000), "max_tokens from UsageUpdate");
        assert_eq!(
            usage.used_tokens,
            Some(3000),
            "used_tokens from UsageUpdate"
        );
        assert_eq!(thread.cumulative_tokens(), Some(900));

        let cost = thread.cost().expect("cost should be set");
        assert!((cost.amount - 0.05).abs() < f64::EPSILON);
        assert_eq!(cost.currency.as_ref(), "EUR");
    });
}

#[gpui::test]
async fn test_clearing_token_usage_also_clears_cost(cx: &mut TestAppContext) {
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
                acp_v1::SessionUpdate::UsageUpdate(
                    acp_v1::UsageUpdate::new(1000, 10000).cost(acp_v1::Cost::new(0.25, "USD")),
                ),
                cx,
            )
            .unwrap();

        assert!(thread.token_usage().is_some());
        assert!(thread.cost().is_some());

        thread.update_token_usage(None, cx);

        assert!(thread.token_usage().is_none());
        assert!(
            thread.cost().is_none(),
            "cost should be cleared when token usage is cleared"
        );
    });
}
