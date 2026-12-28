use super::*;

#[cfg(target_os = "macos")]
#[gpui::test]
async fn test_native_terminal_tool_releases_pty_resources(cx: &mut TestAppContext) {
    use feature_flags::FeatureFlagAppExt as _;

    init_test(cx);
    cx.executor().allow_parking();
    cx.update(|cx| {
        cx.update_flags(true, vec!["sandboxing".to_string()]);
        let mut settings = agent_settings::AgentSettings::get_global(cx).clone();
        settings.tool_permissions.default = settings::ToolPermissionMode::Confirm;
        settings.tool_permissions.tools.remove(TerminalTool::NAME);
        settings.sandbox_permissions = agent_settings::SandboxPermissions::default();
        agent_settings::AgentSettings::override_global(settings, cx);
    });

    let temp_dir = tempfile::tempdir().expect("create terminal working directory");
    let fs = fs::RealFs::new(None, cx.executor());
    let project = Project::test(fs.clone(), [temp_dir.path()], cx).await;
    let thread_store = cx.new(|cx| ThreadStore::new(cx));
    let agent = cx.update(|cx| NativeAgent::new(thread_store, Templates::new(), fs, cx));
    let connection = Rc::new(NativeAgentConnection(agent.clone()));
    let acp_thread = cx
        .update(|cx| connection.new_session(project.clone(), PathList::new(&[temp_dir.path()]), cx))
        .await
        .expect("create native agent session");
    let session_id = acp_thread.read_with(cx, |thread, _cx| thread.session_id().clone());
    let thread = cx.update(|cx| native_thread_for_session(&agent, &session_id, cx));
    let environment = Rc::new(NativeThreadEnvironment {
        agent: agent.downgrade(),
        thread: thread.downgrade(),
        acp_thread: acp_thread.downgrade(),
    });

    #[allow(clippy::arc_with_non_send_sync)]
    let tool = Arc::new(SandboxedTerminalTool::new(project, environment));
    let (event_stream, mut receiver) = ToolCallEventStream::test();
    let task = cx.update(|cx| {
        tool.run(
            ToolInput::resolved(SandboxedTerminalToolInput {
                command: "read -r line </dev/tty".to_string(),
                cd: temp_dir.path().to_string_lossy().into_owned(),
                ..Default::default()
            }),
            event_stream,
            cx,
        )
    });

    let authorization = receiver.expect_authorization().await;
    authorization
        .response
        .send(acp_thread::SelectedPermissionOutcome::new(
            acp_v2::PermissionOptionId::new("allow"),
            acp_v2::PermissionOptionKind::AllowOnce,
        ))
        .expect("authorization response should send");

    let update = receiver.expect_update_fields().await;
    let terminal_id = update
        .content
        .value()
        .into_iter()
        .flatten()
        .find_map(|content| match content {
            acp_v2::ToolCallContent::Terminal(terminal) => Some(terminal.terminal_id.clone()),
            _ => None,
        })
        .expect("terminal tool should announce its real terminal");
    let historical_terminal = acp_thread
        .read_with(cx, |thread, _cx| thread.terminal(terminal_id.clone()))
        .expect("terminal should remain available while the tool call is running")
        .read_with(cx, |terminal, _cx| terminal.inner().clone());
    assert!(
        historical_terminal.read_with(cx, |terminal, _cx| terminal.has_active_pty_resources()),
        "the full terminal tool path should create a real PTY"
    );

    historical_terminal.update(cx, |terminal, _cx| terminal.input(b"\n".to_vec()));

    let result = task.await.expect("native terminal tool call succeeds");
    assert_eq!(result, "Command executed successfully.");
    assert!(
        historical_terminal.read_with(cx, |terminal, _cx| {
            terminal.is_pty() && terminal.pid_getter().is_some()
        }),
        "completed terminal history should retain PTY process metadata"
    );
    assert!(
        !historical_terminal.read_with(cx, |terminal, _cx| terminal.has_active_pty_resources()),
        "completed terminal history should not retain active PTY resources"
    );

    cx.run_until_parked();
    assert!(
        acp_thread.read_with(cx, |thread, _cx| thread.terminal(terminal_id).is_err()),
        "the full terminal tool call should release its terminal from the ACP thread"
    );
    assert!(
        !historical_terminal.read_with(cx, |terminal, _cx| terminal.has_active_pty_resources()),
        "releasing the ACP terminal should keep PTY resources released"
    );
}
