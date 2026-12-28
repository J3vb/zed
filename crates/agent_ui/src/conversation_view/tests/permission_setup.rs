use super::*;

pub(super) fn create_test_acp_thread(
    parent_session_id: Option<acp_v2::SessionId>,
    session_id: &str,
    connection: Rc<dyn AgentConnection>,
    project: Entity<Project>,
    cx: &mut App,
) -> Entity<AcpThread> {
    let action_log = cx.new(|_| ActionLog::new(project.clone()));
    cx.new(|cx| {
        AcpThread::new(
            parent_session_id,
            None,
            None,
            connection,
            project,
            action_log,
            acp_v2::SessionId::new(session_id),
            watch::Receiver::constant(acp_v2::PromptCapabilities::new()),
            cx,
        )
    })
}

pub(super) fn request_test_tool_authorization(
    thread: &Entity<AcpThread>,
    tool_call_id: &str,
    option_id: &str,
    cx: &mut TestAppContext,
) -> Task<acp_thread::RequestPermissionOutcome> {
    request_test_tool_authorization_with_options(
        thread,
        tool_call_id,
        PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new(option_id),
            "Allow",
            acp_v2::PermissionOptionKind::AllowOnce,
        )]),
        cx,
    )
    .1
}

pub(super) fn request_test_tool_authorization_with_options(
    thread: &Entity<AcpThread>,
    tool_call_id: &str,
    options: PermissionOptions,
    cx: &mut TestAppContext,
) -> (
    PermissionRequestId,
    Task<acp_thread::RequestPermissionOutcome>,
) {
    let tool_call_id = acp_v2::ToolCallId::new(tool_call_id);
    let label = format!("Tool {tool_call_id}");
    cx.update(|cx| {
        thread.update(cx, |thread, cx| {
            thread
                .request_tool_call_authorization_with_id(
                    acp_v1::ToolCall::new(acp_v1::ToolCallId::new(tool_call_id.0), label)
                        .kind(acp_v1::ToolKind::Edit)
                        .into(),
                    options,
                    acp_thread::AuthorizationKind::PermissionGrant,
                    cx,
                )
                .expect("permission request should succeed")
        })
    })
}

pub(super) fn select_embedded_child_permission(
    child_view: &Entity<ThreadView>,
    with_patterns: bool,
    cx: &mut VisualTestContext,
) {
    let handle = child_view.read_with(cx, |view, _| view.permission_dropdown_handle.clone());
    cx.update(|window, cx| handle.show(window, cx));
    cx.run_until_parked();
    assert!(
        handle.is_deployed(),
        "the embedded child's dropdown should open"
    );
    let choice = cx
        .debug_bounds("MENU_ITEM-Always for terminal")
        .expect("the rendered dropdown should offer the terminal-wide choice");
    cx.simulate_click(choice.center(), gpui::Modifiers::default());
    cx.run_until_parked();

    if with_patterns {
        let pattern = cx
            .debug_bounds("MENU_ITEM-Always for `cargo test` commands")
            .expect("the rendered persistent dropdown should offer the cargo pattern");
        cx.simulate_click(pattern.center(), gpui::Modifiers::default());
        cx.run_until_parked();
        // Toggling `sort` on and off must leave only `cargo test` checked.
        for _ in 0..2 {
            let pattern = cx
                .debug_bounds("MENU_ITEM-Always for `sort` commands")
                .expect("the rendered persistent dropdown should offer the sort pattern");
            cx.simulate_click(pattern.center(), gpui::Modifiers::default());
            cx.run_until_parked();
        }
        cx.update(|_, cx| handle.hide(cx));
        cx.run_until_parked();
    }
}

pub(super) fn generic_permission_prompt(
    thread: &Entity<AcpThread>,
    subject: Option<serde_json::Value>,
    cx: &mut VisualTestContext,
) -> acp_v2::RequestPermissionRequest {
    let session_id = thread.read_with(cx, |thread, _| thread.session_id().0.to_string());
    serde_json::from_value(serde_json::json!({
        "sessionId": session_id,
        "title": "**Permission title**",
        "description": "`Permission description`",
        "subject": subject,
        "options": [
            {"optionId": "once", "name": "This time", "kind": "allow_once"},
            {"optionId": "always", "name": "Remember", "kind": "allow_always"},
            {"optionId": "reject", "name": "No", "kind": "reject_once"},
            {"optionId": "reject-always", "name": "Never", "kind": "reject_always"},
            {"optionId": "custom", "name": "Ask elsewhere", "kind": "_custom"}
        ],
        "_meta": {"source": "agent", "opaque": [1, 2]}
    }))
    .expect("generic permission fixture should match the SDK schema")
}

pub(super) fn request_test_generic_permission(
    thread: &Entity<AcpThread>,
    request: acp_v2::RequestPermissionRequest,
    cx: &mut VisualTestContext,
) -> (PermissionRequestId, Task<acp_v2::RequestPermissionOutcome>) {
    thread.update(cx, |thread, cx| {
        thread
            .request_permission(request, cx)
            .expect("generic permission request")
    })
}

pub(super) fn click_generic_permission(
    request_id: PermissionRequestId,
    option_id: Option<&str>,
    cx: &mut VisualTestContext,
) {
    let selector = match option_id {
        Some(option_id) => format!("generic-permission-option-{request_id:?}-{option_id}"),
        None => format!("generic-permission-cancel-{request_id:?}"),
    };
    let bounds = cx
        .debug_bounds(Box::leak(selector.into_boxed_str()))
        .expect("rendered permission control");
    cx.simulate_click(bounds.center(), gpui::Modifiers::default());
    cx.run_until_parked();
}

pub(super) fn upsert_permission_test_tool(
    thread: &Entity<AcpThread>,
    tool_call_id: &str,
    cx: &mut VisualTestContext,
) {
    let update = serde_json::from_value(serde_json::json!({
        "toolCallId": tool_call_id,
        "title": "Write permission smoke",
        "kind": "edit",
        "status": "in_progress",
    }))
    .expect("tool fixture");
    thread
        .update(cx, |thread, cx| thread.upsert_wire_tool_call(update, cx))
        .expect("tool update");
}

/// Set up a `ConversationView` whose active thread has a single tool call
/// awaiting permission. Returns the conversation view, its active
/// `ThreadView`, and the entry index of the tool call within the thread.
pub(super) async fn setup_pending_permission_thread<'a>(
    tool_call_id: &str,
    cx: &'a mut TestAppContext,
) -> (
    Entity<ConversationView>,
    Entity<ThreadView>,
    usize,
    &'a mut VisualTestContext,
) {
    let tool_call_id_value = acp_v2::ToolCallId::new(tool_call_id);
    let tool_call = acp_v1::ToolCall::new(
        acp_v1::ToolCallId::new(tool_call_id_value.0.clone()),
        "Run something",
    )
    .kind(acp_v1::ToolKind::Edit);

    let connection = StubAgentConnection::new().with_permission_requests(HashMap::from_iter([(
        tool_call_id_value.clone(),
        PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
            "allow",
            "Allow",
            acp_v2::PermissionOptionKind::AllowOnce,
        )]),
    )]));
    connection.set_next_prompt_updates(vec![acp_v1::SessionUpdate::ToolCall(tool_call)]);

    let (conversation_view, cx) =
        setup_conversation_view(StubAgentServer::new(connection), cx).await;
    add_to_workspace(conversation_view.clone(), cx);

    cx.update(|_window, cx| {
        AgentSettings::override_global(
            AgentSettings {
                notify_when_agent_waiting: NotifyWhenAgentWaiting::Never,
                ..AgentSettings::get_global(cx).clone()
            },
            cx,
        );
    });

    let message_editor = message_editor(&conversation_view, cx);
    message_editor.update_in(cx, |editor, window, cx| {
        editor.set_text("Hello", window, cx);
    });

    active_thread(&conversation_view, cx).update_in(cx, |view, window, cx| view.send(window, cx));

    cx.run_until_parked();

    let thread_view = active_thread(&conversation_view, cx);
    let entry_ix = thread_view.read_with(cx, |view, cx| {
        view.thread
            .read(cx)
            .entries()
            .iter()
            .position(|entry| {
                matches!(
                    entry,
                    acp_thread::AgentThreadEntry::ToolCall(call)
                        if call.id == tool_call_id_value
                )
            })
            .expect("tool call entry should exist after run_until_parked")
    });

    (conversation_view, thread_view, entry_ix, cx)
}

struct TestListView {
    list_state: ListState,
}

impl Render for TestListView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        list(self.list_state.clone(), |_, _, _| {
            div().h(px(20.0)).w_full().into_any_element()
        })
        .size_full()
    }
}

pub(super) fn draw_thread_list_at(
    thread_view: &Entity<ThreadView>,
    scroll_top: ListOffset,
    cx: &mut VisualTestContext,
) {
    let list_state = thread_view.read_with(cx, |view, _cx| view.list_state.clone());
    list_state.scroll_to(scroll_top);
    cx.draw(
        point(px(0.0), px(0.0)),
        size(px(100.0), px(20.0)),
        |_, cx| {
            cx.new(|_| TestListView {
                list_state: list_state.clone(),
            })
            .into_any_element()
        },
    );
}
