use super::*;

#[gpui::test]
async fn test_generic_permission_retains_sdk_request_without_transcript_entries(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (events, _subscription) = track_permission_events(&thread, cx);
    let subjects = [
        Some(
            acp_v2::CommandPermissionSubject::new("cargo test", path!("/test"))
                .tool_call_id(acp_v2::ToolCallId::new("context-only"))
                .terminal_id(acp_v2::TerminalId::new("context-only-terminal"))
                .meta(acp_v2::Meta::from_iter([(
                    "command-data".into(),
                    json!({"nested": [1, true, null]}),
                )]))
                .into(),
        ),
        None,
        Some(acp_v2::RequestPermissionSubject::Other(
            acp_v2::OtherRequestPermissionSubject::new(
                "future_operation",
                [
                    ("payload".into(), json!({"resource": ["one", "two"]})),
                    ("_meta".into(), json!({"opaque": true})),
                ]
                .into_iter()
                .collect(),
            ),
        )),
    ];
    let mut pending = Vec::new();
    for subject in subjects {
        let request = thread.read_with(cx, |thread, _| {
            test_generic_permission_request(thread, "future-choice").subject(subject)
        });
        let (id, response) = thread.update(cx, |thread, cx| {
            thread
                .request_permission(request.clone(), cx)
                .expect("generic permission request")
        });
        thread.read_with(cx, |thread, _| {
            let record = thread.permission_request(id).expect("pending record");
            assert_eq!(record.generic_request(), Some(&request));
            assert!(record.legacy_tool_call_id().is_none());
            assert!(record.legacy_options().is_none());
            assert!(record.legacy_kind().is_none());
            assert!(thread.entries().is_empty());
            assert!(thread.tool_call(&"context-only".into()).is_none());
            assert!(!thread.is_idle_for_retention());
        });
        pending.push((id, response));
    }
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.pending_permission_requests().count(), 3);
    });
    assert_eq!(
        *events.borrow(),
        pending
            .iter()
            .map(|(id, _)| (true, *id))
            .collect::<Vec<_>>()
    );
    for (id, response) in pending {
        thread.update(cx, |thread, cx| thread.cancel_permission_request(id, cx));
        assert_eq!(
            response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
    }
    thread.read_with(cx, |thread, _| {
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert!(thread.entries().is_empty());
        assert!(thread.is_idle_for_retention());
    });
}

#[gpui::test]
async fn test_unknown_terminal_is_resource_not_found(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    thread.update(cx, |thread, cx| {
        let errors = [
            thread.terminal(acp_v2::TerminalId::new("missing")).err(),
            thread
                .kill_terminal(acp_v2::TerminalId::new("missing"), cx)
                .err(),
            thread
                .release_terminal(acp_v2::TerminalId::new("missing"), cx)
                .err(),
        ];
        for error in errors {
            let error = acp_v1::Error::from(error.expect("unknown terminal fails"));
            assert_eq!(error.code, acp_v1::ErrorCode::ResourceNotFound);
            assert_eq!(error.data, Some(json!({"terminalId": "missing"})));
        }
    });
}

#[gpui::test]
async fn test_tool_call_permission_subject_upserts_tool_call(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let subject = |update: acp_v2::ToolCallUpdate| {
        Some(acp_v2::RequestPermissionSubject::from(
            acp_v2::ToolCallPermissionSubject::new(update),
        ))
    };

    let request = thread.read_with(cx, |thread, _| {
        test_generic_permission_request(thread, "allow").subject(subject(
            acp_v2::ToolCallUpdate::new("unseen")
                .title("Run tests")
                .content(vec!["cargo test".into()]),
        ))
    });
    let (first_id, first_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(request, cx)
            .expect("permission for an unseen tool call")
    });
    thread.read_with(cx, |thread, cx| {
        let (_, call) = thread
            .tool_call(&"unseen".into())
            .expect("the subject creates the tool call");
        assert_eq!(call.label.read(cx).source(), "Run tests");
        assert_eq!(call.content().len(), 1);
    });

    let request = thread.read_with(cx, |thread, _| {
        test_generic_permission_request(thread, "allow").subject(subject(
            acp_v2::ToolCallUpdate::new("unseen").title("Run all tests"),
        ))
    });
    let (second_id, second_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(request, cx)
            .expect("permission for a known tool call")
    });
    thread.read_with(cx, |thread, cx| {
        let [AgentThreadEntry::ToolCall(call)] = thread.entries() else {
            panic!("expected the subject to patch the existing tool call");
        };
        assert_eq!(call.label.read(cx).source(), "Run all tests");
        assert_eq!(call.content().len(), 1, "omitted fields keep their value");
    });

    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(first_id, cx);
        thread.cancel_permission_request(second_id, cx);
    });
    assert_eq!(
        first_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    assert_eq!(
        second_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
}

#[gpui::test]
async fn test_generic_permissions_for_same_subject_have_independent_choices(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    let (events, _subscription) = track_permission_events(&thread, cx);
    let subject = acp_v2::RequestPermissionSubject::from(acp_v2::CommandPermissionSubject::new(
        "cargo test",
        path!("/test"),
    ));
    let (first_id, first_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(
                test_generic_permission_request(thread, "first-choice").subject(subject.clone()),
                cx,
            )
            .expect("first permission")
    });
    let (second_id, second_response) = thread.update(cx, |thread, cx| {
        thread
            .request_permission(
                test_generic_permission_request(thread, "second-choice").subject(subject),
                cx,
            )
            .expect("second permission")
    });
    assert_ne!(first_id, second_id);
    thread.update(cx, |thread, cx| {
        thread.select_permission_option(first_id, "second-choice".into(), cx);
        thread.select_permission_option(second_id, "not-offered".into(), cx);
        assert_eq!(
            thread
                .pending_permission_requests()
                .map(|request| request.id)
                .collect::<Vec<_>>(),
            [first_id, second_id]
        );
    });
    assert_eq!(*events.borrow(), [(true, first_id), (true, second_id)]);
    thread.update(cx, |thread, cx| {
        thread.select_permission_option(first_id, "first-choice".into(), cx);
        assert!(thread.permission_request(first_id).is_none());
        thread.select_permission_option(first_id, "second-choice".into(), cx);
        thread.cancel_permission_request(first_id, cx);
        assert!(thread.permission_request(second_id).is_some());
        assert_eq!(thread.pending_permission_requests().count(), 1);
    });
    assert_eq!(
        *events.borrow(),
        [(true, first_id), (true, second_id), (false, first_id)]
    );
    assert_eq!(
        first_response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "first-choice"
        ))
    );
    thread.update(cx, |thread, cx| {
        thread.cancel_permission_request(second_id, cx);
        thread.cancel_permission_request(second_id, cx);
        assert_eq!(thread.pending_permission_requests().count(), 0);
        assert!(thread.entries().is_empty());
    });
    assert_eq!(
        *events.borrow(),
        [
            (true, first_id),
            (true, second_id),
            (false, first_id),
            (false, second_id)
        ]
    );
    assert_eq!(
        second_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
}
