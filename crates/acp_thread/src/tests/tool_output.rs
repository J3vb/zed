use super::*;

#[gpui::test]
fn test_tool_call_raw_output_creation_and_updates_export_latest_content(cx: &mut TestAppContext) {
    init_test(cx);
    let languages =
        cx.update(|cx| Arc::new(LanguageRegistry::test(cx.background_executor().clone())));
    let mut created_with_raw_output = cx.update(|cx| {
        ToolCall::from_acp(
            acp_v1::ToolCall::new("created", "Tool").raw_output(serde_json::json!("first")),
            Some(ToolCallStatus::Pending),
            languages.clone(),
            &HashMap::default(),
            cx,
        )
        .expect("raw-only tool call should convert")
    });
    let mut updated_with_raw_output = cx.update(|cx| {
        ToolCall::from_acp(
            acp_v1::ToolCall::new("updated", "Tool"),
            Some(ToolCallStatus::Pending),
            languages.clone(),
            &HashMap::default(),
            cx,
        )
        .expect("empty tool call should convert")
    });

    let created_export = cx.read(|cx| created_with_raw_output.to_markdown(cx));
    cx.update(|cx| {
        updated_with_raw_output
            .apply_patch(
                ToolCallPatch::legacy(
                    acp_v1::ToolCallUpdateFields::new().raw_output(serde_json::json!("first")),
                    None,
                ),
                languages.clone(),
                ToolTerminalResolver::registered(&HashMap::default()),
                cx,
            )
            .expect("first raw output update should apply");
    });
    let first_update_export = cx.read(|cx| updated_with_raw_output.to_markdown(cx));
    let Some(ToolCallContent::ContentBlock { block, .. }) =
        updated_with_raw_output.content().first()
    else {
        panic!("expected raw output content");
    };
    let raw_markdown = block
        .markdown()
        .expect("raw output should be Markdown")
        .clone();
    cx.update(|cx| {
        created_with_raw_output
            .apply_patch(
                ToolCallPatch::legacy(
                    acp_v1::ToolCallUpdateFields::new().raw_output(serde_json::json!("second")),
                    None,
                ),
                languages.clone(),
                ToolTerminalResolver::registered(&HashMap::default()),
                cx,
            )
            .expect("second raw output update should apply");
        updated_with_raw_output
            .apply_patch(
                ToolCallPatch::legacy(
                    acp_v1::ToolCallUpdateFields::new().raw_output(serde_json::json!("second")),
                    None,
                ),
                languages.clone(),
                ToolTerminalResolver::registered(&HashMap::default()),
                cx,
            )
            .expect("second raw output update should apply");
    });
    let latest_exports = cx.read(|cx| {
        assert_eq!(raw_markdown.read(cx).source(), "second");
        (
            created_with_raw_output.to_markdown(cx),
            updated_with_raw_output.to_markdown(cx),
        )
    });
    assert_eq!(
        (created_export, first_update_export, latest_exports),
        (
            "**Tool Call: Tool**\nStatus: Pending\n\nfirst\n\n".to_string(),
            "**Tool Call: Tool**\nStatus: Pending\n\nfirst\n\n".to_string(),
            (
                "**Tool Call: Tool**\nStatus: Pending\n\nsecond\n\n".to_string(),
                "**Tool Call: Tool**\nStatus: Pending\n\nsecond\n\n".to_string(),
            ),
        )
    );
}

#[gpui::test]
fn test_tool_call_clearing_structured_content_restores_retained_raw_output(
    cx: &mut TestAppContext,
) {
    init_test(cx);
    let languages =
        cx.update(|cx| Arc::new(LanguageRegistry::test(cx.background_executor().clone())));
    let mut call = cx.update(|cx| {
        ToolCall::from_acp(
            acp_v1::ToolCall::new("tool", "Tool")
                .content(vec!["structured".into()])
                .raw_output(serde_json::json!("raw")),
            Some(ToolCallStatus::Pending),
            languages.clone(),
            &HashMap::default(),
            cx,
        )
        .expect("tool call should convert")
    });
    cx.read(|cx| {
        assert_eq!(
            call.to_markdown(cx),
            "**Tool Call: Tool**\nStatus: Pending\n\nstructured\n\n"
        );
    });
    cx.update(|cx| {
        call.apply_patch(
            ToolCallPatch::legacy(
                acp_v1::ToolCallUpdateFields::new().raw_output(serde_json::json!("new raw")),
                None,
            ),
            languages.clone(),
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("raw output should update without replacing structured content");
        assert_eq!(
            call.to_markdown(cx),
            "**Tool Call: Tool**\nStatus: Pending\n\nstructured\n\n"
        );
    });
    cx.update(|cx| {
        call.apply_patch(
            ToolCallPatch::legacy(acp_v1::ToolCallUpdateFields::new().content(vec![]), None),
            languages.clone(),
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("clearing structured content should apply");
    });
    cx.read(|cx| {
        assert_eq!(call.raw_output, Some(serde_json::json!("new raw")));
        assert_eq!(
            call.to_markdown(cx),
            "**Tool Call: Tool**\nStatus: Pending\n\nnew raw\n\n"
        );
    });
    cx.update(|cx| {
        call.apply_patch(
            ToolCallPatch::legacy(
                acp_v1::ToolCallUpdateFields::new().content(vec!["replacement".into()]),
                None,
            ),
            languages,
            ToolTerminalResolver::registered(&HashMap::default()),
            cx,
        )
        .expect("structured content should replace the raw fallback");
        assert_eq!(
            call.to_markdown(cx),
            "**Tool Call: Tool**\nStatus: Pending\n\nreplacement\n\n"
        );
    });
}
