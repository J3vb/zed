use super::*;

#[gpui::test]
async fn test_generic_tool_permissions_attach_to_existing_tool(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    upsert_permission_test_tool(&thread, "permission-tool", cx);
    cx.run_until_parked();
    let request = generic_permission_prompt(
        &thread,
        Some(serde_json::json!({
            "type": "tool_call", "toolCall": {"toolCallId": "permission-tool"}
        })),
        cx,
    );
    let (first_id, first_response) = request_test_generic_permission(&thread, request.clone(), cx);
    let (second_id, second_response) =
        request_test_generic_permission(&thread, request.clone(), cx);
    cx.run_until_parked();
    let card = cx
        .debug_bounds("tool-call-permission-tool-standalone")
        .expect("existing tool card");
    for request_id in [first_id, second_id] {
        let selector =
            Box::leak(format!("generic-permission-option-{request_id:?}-custom").into_boxed_str());
        let control = cx.debug_bounds(selector).expect("attached choice");
        assert!(control.top() >= card.top() && control.bottom() <= card.bottom());
        assert!(control.left() >= card.left() && control.right() <= card.right());
    }
    assert!(cx.debug_bounds("standalone-generic-permissions").is_none());
    thread.read_with(cx, |thread, _| {
        let (_, tool) = thread.tool_call(&"permission-tool".into()).expect("tool");
        assert!(tool.authorization_id().is_none());
        assert_eq!(tool.status(), acp_thread::ToolCallStatus::InProgress);
        assert_eq!(thread.entries().len(), 1);
    });
    click_generic_permission(second_id, Some("custom"), cx);
    assert_eq!(
        second_response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "custom"
        ))
    );
    thread.read_with(cx, |thread, _| {
        assert!(thread.permission_request(first_id).is_some());
        assert!(thread.permission_request(second_id).is_none());
    });
    click_generic_permission(first_id, None, cx);
    assert_eq!(
        first_response.await,
        acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
    );
    thread.read_with(cx, |thread, _| {
        let (_, tool) = thread.tool_call(&"permission-tool".into()).expect("tool");
        assert_eq!(tool.status(), acp_thread::ToolCallStatus::InProgress);
    });
}

#[gpui::test]
async fn test_generic_tool_permission_attaches_to_the_tool_its_subject_creates(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let request = generic_permission_prompt(
        &thread,
        Some(serde_json::json!({
            "type": "tool_call", "toolCall": {"toolCallId": "late-permission-tool"}
        })),
        cx,
    );
    let (request_id, response) = request_test_generic_permission(&thread, request, cx);
    cx.run_until_parked();
    thread.read_with(cx, |thread, _| assert_eq!(thread.entries().len(), 1));
    assert!(cx.debug_bounds("standalone-generic-permissions").is_none());
    assert!(
        cx.debug_bounds("tool-call-late-permission-tool-standalone")
            .is_some()
    );
    click_generic_permission(request_id, Some("reject"), cx);
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "reject"
        ))
    );
    thread.read_with(cx, |thread, _| assert_eq!(thread.entries().len(), 1));
}

#[gpui::test]
async fn test_generic_tool_permission_floats_only_when_offscreen(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    upsert_permission_test_tool(&thread, "floating-permission-tool", cx);
    thread.update(cx, |thread, cx| {
        thread
            .handle_session_update(
                acp_v1::SessionUpdate::AgentMessageChunk(acp_v1::ContentChunk::new(
                    "More content\n\n".repeat(100).into(),
                )),
                cx,
            )
            .expect("following message");
    });
    let request = generic_permission_prompt(
        &thread,
        Some(serde_json::json!({
            "type": "tool_call", "toolCall": {"toolCallId": "floating-permission-tool"}
        })),
        cx,
    );
    let (request_id, response) = request_test_generic_permission(&thread, request, cx);
    cx.run_until_parked();
    thread_view.update(cx, |view, cx| {
        view.list_state.scroll_to(ListOffset {
            item_ix: 0,
            offset_in_item: px(0.0),
        });
        cx.notify();
    });
    cx.run_until_parked();
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none()
        );
    });
    thread_view.update(cx, |view, cx| {
        view.list_state.scroll_to_end();
        cx.notify();
    });
    cx.run_until_parked();
    assert!(
        cx.debug_bounds("tool-call-floating-permission-tool-floating")
            .is_some()
    );
    click_generic_permission(request_id, Some("once"), cx);
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new("once"))
    );
    thread_view.update_in(cx, |view, window, cx| {
        assert!(
            view.render_main_agent_awaiting_permission(window, cx)
                .is_none()
        );
    });
}

#[gpui::test]
async fn test_generic_tool_permission_with_multiple_terminals(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    thread
        .update(cx, |thread, cx| {
            thread.upsert_wire_tool_call(
                acp_v2::ToolCallUpdate::new("terminal-permission")
                    .title("Run command")
                    .kind(acp_v2::ToolKind::Execute)
                    .content(vec![
                        acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new("first")),
                        acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new("second")),
                    ]),
                cx,
            )
        })
        .expect("reported terminals");
    let request = generic_permission_prompt(
        &thread,
        Some(serde_json::json!({
            "type": "tool_call", "toolCall": {"toolCallId": "terminal-permission"}
        })),
        cx,
    );
    let (request_id, response) = request_test_generic_permission(&thread, request, cx);
    cx.run_until_parked();
    assert!(cx.debug_bounds("standalone-generic-permissions").is_none());
    click_generic_permission(request_id, Some("always"), cx);
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "always"
        ))
    );
}

#[gpui::test]
async fn v2_permission_description_click_does_not_answer_request(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation, cx) = setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation.clone(), true, cx);
    let thread = active_thread(&conversation, cx).read_with(cx, |view, _| view.thread.clone());
    let source = "**[Read details](https://example.org)**";
    let request = generic_permission_prompt(&thread, None, cx).description(source);
    let (id, mut response) = request_test_generic_permission(&thread, request, cx);
    cx.run_until_parked();
    let text = cx
        .debug_bounds("generic-permission-description-**[Read details](https://example.org)**")
        .expect("permission description");
    cx.simulate_click(
        gpui::point(text.left() + px(5.), text.center().y),
        gpui::Modifiers::default(),
    );
    cx.run_until_parked();
    assert!(cx.opened_url().is_none());
    assert!((&mut response).now_or_never().is_none());
    click_generic_permission(id, Some("reject"), cx);
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "reject"
        ))
    );
}

#[gpui::test]
async fn test_generic_permissions_render_without_transcript_anchors(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    for (subject, selector) in [
        (
            Some(serde_json::json!({
                "type": "command", "command": "echo **literal**", "cwd": "/tmp"
            })),
            Some("generic-permission-command-echo **literal**"),
        ),
        (None, None),
        (
            Some(serde_json::json!({
                "type": "_future_subject",
                "command": "not a command subject",
                "nested": {"approval": true}
            })),
            Some("generic-permission-unknown-_future_subject"),
        ),
    ] {
        let request = generic_permission_prompt(&thread, subject, cx);
        let (request_id, response) = request_test_generic_permission(&thread, request.clone(), cx);
        cx.run_until_parked();
        assert!(
            cx.debug_bounds("generic-permission-title-**Permission title**")
                .is_some()
        );
        assert!(
            cx.debug_bounds("generic-permission-description-`Permission description`")
                .is_some()
        );
        if let Some(selector) = selector {
            assert!(cx.debug_bounds(selector).is_some());
        }
        assert!(
            cx.debug_bounds("generic-permission-command-not a command subject")
                .is_none()
        );
        thread_view.update_in(cx, |view, window, cx| {
            assert!(
                view.render_main_agent_awaiting_permission(window, cx)
                    .is_none()
            );
        });
        for option in &request.options {
            let selector: &'static str = Box::leak(
                format!(
                    "generic-permission-option-{request_id:?}-{}",
                    option.option_id
                )
                .into_boxed_str(),
            );
            assert!(
                cx.debug_bounds(selector).is_some(),
                "every offered option, including unknown kinds, must be selectable"
            );
        }
        thread.read_with(cx, |thread, _| {
            assert!(thread.entries().is_empty());
            assert_eq!(
                thread
                    .permission_request(request_id)
                    .and_then(PermissionRequest::generic_request),
                Some(&request)
            );
        });
        click_generic_permission(request_id, None, cx);
        assert_eq!(
            response.await,
            acp_v2::RequestPermissionOutcome::Cancelled(Default::default())
        );
        assert!(
            cx.debug_bounds("generic-permission-title-**Permission title**")
                .is_none()
        );
    }
}

pub(super) struct CapturedGenericPermissionCards {
    pub(super) thread_view: Entity<ThreadView>,
    pub(super) requests: Vec<(PermissionRequestId, acp_v2::RequestPermissionRequest)>,
}

impl Render for CapturedGenericPermissionCards {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .w(px(300.0))
            .children(self.requests.iter().map(|(request_id, request)| {
                self.thread_view.update(cx, |view, cx| {
                    view.render_generic_permission_card(
                        view.session_id.clone(),
                        *request_id,
                        request,
                        None,
                        cx,
                    )
                })
            }))
    }
}

#[gpui::test]
async fn test_generic_permission_long_choices_fit_narrow_card(cx: &mut TestAppContext) {
    init_test(cx);
    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::default_response(), cx).await;
    add_to_workspace_with_size(conversation_view.clone(), true, cx);
    let thread_view = active_thread(&conversation_view, cx);
    let thread = thread_view.read_with(cx, |view, _| view.thread.clone());
    let mut request = generic_permission_prompt(&thread, None, cx).description(None);
    request.options = [
        ("once", acp_v2::PermissionOptionKind::AllowOnce),
        ("permanently", acp_v2::PermissionOptionKind::AllowAlways),
    ]
    .into_iter()
    .map(|(suffix, kind)| {
        acp_v2::PermissionOption::new(
            suffix,
            format!("Apply this permission to commands in /a/very/long/project/path — {suffix}"),
            kind,
        )
    })
    .collect();
    let (request_id, response) = request_test_generic_permission(&thread, request.clone(), cx);
    let original_root = cx.update(|window, _| {
        window
            .root::<MultiWorkspace>()
            .flatten()
            .expect("workspace root")
    });
    cx.replace_root_view(|_, _| CapturedGenericPermissionCards {
        thread_view: thread_view.clone(),
        requests: vec![(request_id, request)],
    });
    cx.run_until_parked();
    let card_selector: &'static str =
        Box::leak(format!("generic-permission-{request_id:?}").into_boxed_str());
    let card = cx
        .debug_bounds(card_selector)
        .expect("narrow permission card");
    assert_eq!(card.size.width, px(300.0));
    for option_id in ["once", "permanently"] {
        let selector: &'static str = Box::leak(
            format!("generic-permission-option-{request_id:?}-{option_id}").into_boxed_str(),
        );
        let option = cx.debug_bounds(selector).expect("long-label choice");
        assert!(
            option.left() >= card.left() && option.right() <= card.right(),
            "{option_id}: {option:?} exceeds {card:?}"
        );
    }
    click_generic_permission(request_id, Some("permanently"), cx);
    assert_eq!(
        response.await,
        acp_v2::RequestPermissionOutcome::Selected(acp_v2::SelectedPermissionOutcome::new(
            "permanently"
        ))
    );
    drop(original_root);
}
