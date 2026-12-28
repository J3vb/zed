use super::*;

#[gpui::test]
async fn test_elicitation_is_available(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());

    let result = thread.update(cx, |thread, cx| {
        thread.request_elicitation(
            acp_v2::CreateElicitationRequest::new(
                acp_v2::ElicitationFormMode::new(
                    acp_v2::ElicitationSessionScope::new(session_id),
                    acp_v2::ElicitationSchema::new().string("name", true),
                ),
                "Provide a name",
            ),
            cx,
        )
    });

    assert!(result.is_ok());
    thread.read_with(cx, |thread, _| {
        assert!(matches!(
            thread.entries(),
            [AgentThreadEntry::Elicitation(_)]
        ));
    });
}

#[gpui::test]
async fn test_form_elicitation_accepts_response(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let tool_call_id = acp_v2::ToolCallId::new("tool-1");

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id.clone())
                            .tool_call_id(tool_call_id.clone()),
                        acp_v2::ElicitationSchema::new().string("name", true),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .unwrap()
    });

    let elicitation_id = thread.read_with(cx, |thread, _| {
        let (elicitation_id, elicitation) = only_thread_elicitation(thread);
        let acp_v2::ElicitationScope::Session(scope) = elicitation.request.scope() else {
            panic!("expected session-scoped elicitation");
        };
        assert_eq!(scope.tool_call_id.as_ref(), Some(&tool_call_id));
        elicitation_id
    });

    let expected_content = AcpIndexMap::from([(
        "name".to_string(),
        acp_v2::ElicitationContentValue::from("Ada"),
    )]);
    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &elicitation_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new().content(expected_content.clone()),
            )),
            cx,
        );
    });

    let response = response_task.await;
    assert_eq!(
        response.action,
        acp_v2::ElicitationAction::Accept(
            acp_v2::ElicitationAcceptAction::new().content(expected_content)
        )
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&elicitation_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Accepted));
    });
}

#[gpui::test]
async fn test_url_elicitation_can_be_completed(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let entry_id = thread.read_with(cx, |thread, _| {
        let (entry_id, _) = only_thread_elicitation(thread);
        entry_id
    });

    thread.update(cx, |thread, cx| {
        thread.complete_url_elicitation(&url_elicitation_id, cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(
            elicitation.status,
            ElicitationStatus::Pending { .. }
        ));
    });
    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    thread.update(cx, |thread, cx| {
        thread.complete_url_elicitation(&url_elicitation_id, cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Completed));
    });
}

#[gpui::test]
async fn test_idle_cancel_cancels_accepted_url_elicitation(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let entry_id = thread.read_with(cx, |thread, _| {
        let (entry_id, _) = only_thread_elicitation(thread);
        entry_id
    });

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));

    thread.update(cx, |thread, cx| {
        thread.cancel(cx).detach_and_log_err(cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });

    thread.update(cx, |thread, cx| {
        thread.complete_url_elicitation(&url_elicitation_id, cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_cancel_accepted_url_elicitation_marks_canceled(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");

    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .unwrap()
    });

    let entry_id = thread.read_with(cx, |thread, _| {
        let (entry_id, _) = only_thread_elicitation(thread);
        entry_id
    });

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Accepted));
    });

    thread.update(cx, |thread, cx| {
        thread.cancel(cx).detach_and_log_err(cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });

    thread.update(cx, |thread, cx| {
        thread.complete_url_elicitation(&url_elicitation_id, cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}

#[gpui::test]
async fn test_turn_cancel_cancels_accepted_url_elicitation_from_previous_turn(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    let prompt_count = Rc::new(RefCell::new(0usize));
    let connection = Rc::new(FakeAgentConnection::new().on_user_message({
        let prompt_count = prompt_count.clone();
        move |_request, _thread, _cx| {
            let stop_reason = {
                let mut prompt_count = prompt_count.borrow_mut();
                let stop_reason = if *prompt_count == 0 {
                    acp_v1::StopReason::EndTurn
                } else {
                    acp_v1::StopReason::Cancelled
                };
                *prompt_count += 1;
                stop_reason
            };

            async move { Ok(acp_v1::PromptResponse::new(stop_reason)) }.boxed_local()
        }
    }));
    let thread = cx
        .update(|cx| {
            connection.new_session(project, PathList::new(&[Path::new(path!("/test"))]), cx)
        })
        .await
        .expect("new session should succeed");

    let response = thread
        .update(cx, |thread, cx| thread.send(vec!["first turn".into()], cx))
        .await
        .expect("first turn should succeed")
        .expect("first turn should return a response");
    assert!(
        matches!(response, SubmissionResponse::LegacyCompleted(response)
            if response.stop_reason == acp_v1::StopReason::EndTurn)
    );

    let session_id = thread.read_with(cx, |thread, _| thread.session_id().clone());
    let url_elicitation_id = acp_v2::ElicitationId::new("url-1");
    let response_task = thread.update(cx, |thread, cx| {
        thread
            .request_elicitation(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationUrlMode::new(
                        acp_v2::ElicitationSessionScope::new(session_id),
                        url_elicitation_id.clone(),
                        "https://example.com/complete",
                    ),
                    "Complete this in the browser",
                ),
                cx,
            )
            .expect("url elicitation should be accepted")
    });

    let entry_id = thread.read_with(cx, |thread, _| {
        let (entry_id, _) = latest_thread_elicitation(thread);
        entry_id
    });

    thread.update(cx, |thread, cx| {
        thread.respond_to_elicitation(
            &entry_id,
            acp_v2::CreateElicitationResponse::new(acp_v2::ElicitationAction::Accept(
                acp_v2::ElicitationAcceptAction::new(),
            )),
            cx,
        );
    });
    assert!(matches!(
        response_task.await.action,
        acp_v2::ElicitationAction::Accept(_)
    ));

    let response = thread
        .update(cx, |thread, cx| thread.send(vec!["second turn".into()], cx))
        .await
        .expect("second turn should succeed")
        .expect("second turn should return a response");
    assert!(
        matches!(response, SubmissionResponse::LegacyCompleted(response)
            if response.stop_reason == acp_v1::StopReason::Cancelled)
    );
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });

    thread.update(cx, |thread, cx| {
        thread.complete_url_elicitation(&url_elicitation_id, cx);
    });
    thread.read_with(cx, |thread, _| {
        let Some((_, elicitation)) = thread.elicitation(&entry_id) else {
            panic!("missing elicitation entry");
        };
        assert!(matches!(elicitation.status, ElicitationStatus::Canceled));
    });
}
