use super::*;

pub(super) fn test_generic_permission_request(
    thread: &AcpThread,
    option_id: &str,
) -> acp_v2::RequestPermissionRequest {
    acp_v2::RequestPermissionRequest::new(
        thread.session_id().clone(),
        "Approve operation",
        vec![
            acp_v2::PermissionOption::new(
                option_id,
                "Future choice",
                acp_v2::PermissionOptionKind::Other("future_choice".into()),
            )
            .meta(acp_v2::Meta::from_iter([(
                "option-data".into(),
                json!({"opaque": [1, null]}),
            )])),
        ],
    )
    .description("Explanation for the permission prompt".to_owned())
    .meta(acp_v2::Meta::from_iter([(
        "request-data".into(),
        json!({"opaque": {"preserved": true}}),
    )]))
}

pub(super) fn track_permission_events(
    thread: &Entity<AcpThread>,
    cx: &mut TestAppContext,
) -> (Rc<RefCell<Vec<(bool, PermissionRequestId)>>>, Subscription) {
    let events = Rc::new(RefCell::new(Vec::new()));
    let subscription = cx.update(|cx| {
        cx.subscribe(thread, {
            let events = events.clone();
            move |_, event, _| match event {
                AcpThreadEvent::ToolAuthorizationRequested(id) => {
                    events.borrow_mut().push((true, *id))
                }
                AcpThreadEvent::ToolAuthorizationReceived(id) => {
                    events.borrow_mut().push((false, *id))
                }
                _ => {}
            }
        })
    });
    (events, subscription)
}

pub(super) fn start_test_turn(
    thread: &Entity<AcpThread>,
    cx: &mut TestAppContext,
) -> (
    oneshot::Sender<Result<acp_v1::PromptResponse>>,
    BoxFuture<'static, Result<Option<acp_v1::PromptResponse>>>,
) {
    let (complete, completion) = oneshot::channel::<Result<acp_v1::PromptResponse>>();
    let request = thread.update(cx, |thread, cx| {
        let id = thread.register_submission(Arc::from([]), cx);
        thread.run_turn(id, cx, async move |_, _| completion.await?)
    });
    (
        complete,
        async move {
            match request.await? {
                Some(SubmissionResponse::LegacyCompleted(response)) => Ok(Some(response)),
                None => Ok(None),
                Some(SubmissionResponse::Accepted(_)) => {
                    Err(anyhow!("Expected legacy test turn completion"))
                }
            }
        }
        .boxed(),
    )
}

pub(super) fn request_test_permission(
    thread: &Entity<AcpThread>,
    tool_call_id: acp_v2::ToolCallId,
    cx: &mut TestAppContext,
) -> Task<RequestPermissionOutcome> {
    request_test_permission_with_id(thread, tool_call_id, cx).1
}

pub(super) fn request_test_permission_with_id(
    thread: &Entity<AcpThread>,
    tool_call_id: acp_v2::ToolCallId,
    cx: &mut TestAppContext,
) -> (PermissionRequestId, Task<RequestPermissionOutcome>) {
    thread.update(cx, |thread, cx| {
        thread
            .request_tool_call_authorization_with_id(
                acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0), "Needs permission")
                    .into(),
                PermissionOptions::Flat(vec![
                    acp_v2::PermissionOption::new(
                        acp_v2::PermissionOptionId::new("allow"),
                        "Allow",
                        acp_v2::PermissionOptionKind::AllowOnce,
                    ),
                    acp_v2::PermissionOption::new(
                        acp_v2::PermissionOptionId::new("reject"),
                        "Reject",
                        acp_v2::PermissionOptionKind::RejectOnce,
                    ),
                ]),
                AuthorizationKind::PermissionGrant,
                cx,
            )
            .expect("permission request should succeed")
    })
}

pub(super) fn request_test_form_elicitation(
    thread: &Entity<AcpThread>,
    cx: &mut TestAppContext,
) -> (ElicitationEntryId, Task<acp_v2::CreateElicitationResponse>) {
    thread.update(cx, |thread, cx| {
        thread
            .request_elicitation_with_id(
                acp_v2::CreateElicitationRequest::new(
                    acp_v2::ElicitationFormMode::new(
                        acp_v2::ElicitationSessionScope::new(thread.session_id().clone()),
                        acp_v2::ElicitationSchema::new().string("name", false),
                    ),
                    "Provide a name",
                ),
                cx,
            )
            .expect("form elicitation should succeed")
    })
}

pub(super) fn set_prevent_idle_sleep(enabled: bool, cx: &mut TestAppContext) {
    cx.update(|cx| {
        SettingsStore::update_global(cx, |store, cx| {
            store.update_user_settings(cx, |content| {
                content.agent.get_or_insert_default().prevent_idle_sleep = Some(enabled);
            });
        });
    });
}
