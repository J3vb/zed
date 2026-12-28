use super::*;

#[cfg(unix)]
#[gpui::test]
async fn test_terminal_environment_pairs_reach_process(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(::terminal::HeadlessTerminal(true)));
    let terminal = thread
        .update(cx, |thread, cx| {
            thread.create_terminal(
                r#"[ "$ZED_ACP_PAIR" = 'quote "$literal" héllo' ] &&
                       [ "${ZED_ACP_EMPTY+x}" = x ] && [ -z "$ZED_ACP_EMPTY" ] &&
                       [ "$PAGER" = caller-pager ] && [ "$GIT_PAGER" = cat ]"#
                    .into(),
                Vec::new(),
                vec![
                    ("ZED_ACP_PAIR".into(), "overridden".into()),
                    ("ZED_ACP_PAIR".into(), r#"quote "$literal" héllo"#.into()),
                    ("ZED_ACP_EMPTY".into(), String::new()),
                    ("PAGER".into(), "caller-pager".into()),
                ],
                None,
                None,
                None,
                util::get_default_system_shell_preferring_bash(),
                cx,
            )
        })
        .await
        .expect("client process with environment pairs");
    let exit = terminal
        .read_with(cx, |terminal, _| terminal.wait_for_exit())
        .expect("client process exit")
        .await;
    assert_eq!(exit.exit_code, Some(0));
}

#[gpui::test]
async fn test_native_tool_terminal_references_require_client_processes(cx: &mut TestAppContext) {
    init_test(cx);
    let thread = new_test_thread(cx).await;
    cx.executor().allow_parking();
    cx.update(|cx| cx.set_global(::terminal::HeadlessTerminal(true)));
    let terminal = thread
        .update(cx, |thread, cx| {
            thread.create_terminal(
                "echo native-output".into(),
                Vec::new(),
                Vec::new(),
                None,
                None,
                None,
                util::get_default_system_shell_preferring_bash(),
                cx,
            )
        })
        .await
        .expect("real client process");
    let terminal_id = terminal.read_with(cx, |terminal, _| terminal.id().clone());
    let lower = terminal.read_with(cx, |terminal, _| terminal.inner().clone());
    let process_exit = terminal.read_with(cx, |terminal, _| {
        assert!(terminal.is_process_backed());
        terminal.wait_for_exit().expect("client process exit")
    });
    process_exit.await;
    thread.update(cx, |thread, cx| {
        assert!(terminal.read(cx).is_process_backed());
        let inner_meta = acp_v2::Meta::from_iter([("inner".into(), json!({"all": [1, 2]}))]);
        let item_meta = acp_v2::Meta::from_iter([("item".into(), json!({"keep": true}))]);
        let source = acp_v2::ContentBlock::Text(acp_v2::TextContent::new("text").meta(inner_meta));
        let content = vec![
            acp_v2::ToolCallContent::Content(Box::new(
                acp_v2::Content::new(source.clone()).meta(item_meta.clone()),
            )),
            acp_v2::ToolCallContent::Terminal(
                acp_v2::Terminal::new(terminal_id.clone()).meta(item_meta.clone()),
            ),
        ];
        let id = acp_v2::ToolCallId::new("native-content");
        thread
            .upsert_local_tool_call(
                acp_v2::ToolCallUpdate::new(id.clone())
                    .title("Native tool")
                    .content(content.clone()),
                cx,
            )
            .expect("native content can reference a completed client process");
        thread
            .update_tool_call(acp_v2::ToolCallUpdate::new(id.clone()).content(content), cx)
            .expect("native content update uses the same conversion");
        let (_, call) = thread.tool_call(&id).expect("tool");
        assert_eq!(call.structured_content.len(), 2);
        let ToolCallContent::ContentBlock { block, meta } =
            call.structured_content.first().expect("content")
        else {
            panic!("expected retained content block");
        };
        assert_eq!(block.source.as_ref(), Some(&source));
        assert_eq!(meta.as_ref(), Some(&item_meta));
        let ToolCallContent::Terminal {
            terminal: retained,
            meta,
        } = call.structured_content.last().expect("terminal")
        else {
            panic!("expected retained terminal");
        };
        assert_eq!(retained, &terminal);
        assert_eq!(meta.as_ref(), Some(&item_meta));
        assert!(retained.read(cx).is_process_backed());
        assert_eq!(retained.read(cx).inner(), &lower);
        assert_eq!(thread.terminals.len(), 1);

        let missing = acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new("missing"));
        assert!(
            thread
                .upsert_local_tool_call(
                    acp_v2::ToolCallUpdate::new("missing-content")
                        .title("Missing")
                        .content(vec![missing.clone()]),
                    cx,
                )
                .is_err()
        );
        assert!(thread.tool_call(&"missing-content".into()).is_none());
        assert!(
            thread
                .update_tool_call(
                    acp_v2::ToolCallUpdate::new(id.clone())
                        .title("Must not mutate")
                        .content(vec![missing]),
                    cx,
                )
                .is_err()
        );
        assert!(thread.terminal(acp_v2::TerminalId::new("missing")).is_err());
        assert_eq!(thread.terminals.len(), 1);
        let (_, call) = thread.tool_call(&id).expect("unchanged tool");
        assert_eq!(call.title.as_deref(), Some("Native tool"));
        assert_eq!(call.terminals().next(), Some(&terminal));

        thread
            .upsert_display_terminal("agent-display".into(), DisplayTerminalPatch::default(), cx)
            .expect("existing agent-owned display");
        let display = acp_v2::ToolCallContent::Terminal(acp_v2::Terminal::new("agent-display"));
        assert!(
            thread
                .upsert_local_tool_call(
                    acp_v2::ToolCallUpdate::new("display-create")
                        .title("Must not create")
                        .content(vec![display.clone()]),
                    cx,
                )
                .is_err()
        );
        assert!(thread.tool_call(&"display-create".into()).is_none());
        assert!(
            thread
                .update_tool_call(
                    acp_v2::ToolCallUpdate::new(id.clone())
                        .title("Must not mutate")
                        .content(vec![display.clone()]),
                    cx,
                )
                .is_err()
        );
        assert!(
            thread
                .request_tool_call_update_authorization(
                    acp_v2::ToolCallUpdate::new(id.clone())
                        .title("Must not authorize")
                        .content(vec![display]),
                    PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
                        "allow",
                        "Allow",
                        acp_v2::PermissionOptionKind::AllowOnce,
                    )]),
                    AuthorizationKind::PermissionGrant,
                    cx,
                )
                .is_err()
        );
        let (_, call) = thread.tool_call(&id).expect("unchanged native tool");
        assert_eq!(call.title.as_deref(), Some("Native tool"));
        assert_eq!(call.terminals().next(), Some(&terminal));
        assert!(call.authorization_id().is_none());
        assert!(thread.pending_permission_requests().next().is_none());
        assert_eq!(thread.terminals.len(), 2);
    });
    terminal.read_with(cx, |terminal, _| {
        let output = terminal.output().expect("completed client process");
        assert!(output.content.contains("native-output"));
        assert_eq!(output.exit_status.exit_code, Some(0));
    });
}
