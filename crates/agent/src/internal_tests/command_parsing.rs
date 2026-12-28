use super::*;
use crate::command_dispatch::mcp_message_content_to_acp_content_block;

#[test]
fn test_ambiguous_mcp_prompt_names() {
    // Reserving the built-in `/compact` forces a same-named MCP prompt to be
    // server-qualified so it stays reachable; unique names stay bare.
    let ambiguous = ambiguous_mcp_prompt_names([COMPACT_COMMAND_NAME], ["compact", "deploy"]);
    assert!(ambiguous.contains("compact"));
    assert!(!ambiguous.contains("deploy"));

    // Without the reservation, a unique MCP prompt is left bare.
    let ambiguous = ambiguous_mcp_prompt_names([], ["compact", "deploy"]);
    assert!(ambiguous.is_empty());

    // Two MCP prompts sharing a name are both qualified regardless of
    // reservation.
    let ambiguous = ambiguous_mcp_prompt_names([], ["dup", "dup", "unique"]);
    assert!(ambiguous.contains("dup"));
    assert!(!ambiguous.contains("unique"));
}

#[test]
fn test_qualified_compact_commands_are_not_native_compact() {
    let unqualified_blocks = [acp_v2::ContentBlock::from("/compact")];
    let unqualified = Command::parse(&unqualified_blocks).unwrap();
    assert!(unqualified.is_unqualified("compact"));

    let mcp_blocks = [acp_v2::ContentBlock::from("/server.compact")];
    let mcp_qualified = Command::parse(&mcp_blocks).unwrap();
    assert_eq!(mcp_qualified.prompt_name, "compact");
    assert_eq!(mcp_qualified.explicit_server_id, Some("server"));
    assert!(!mcp_qualified.is_unqualified("compact"));

    let skill_blocks = [acp_v2::ContentBlock::from("/:compact")];
    let skill_qualified = Command::parse(&skill_blocks).unwrap();
    assert_eq!(skill_qualified.prompt_name, "compact");
    assert_eq!(skill_qualified.skill_scope, Some(""));
    assert!(!skill_qualified.is_unqualified("compact"));
}

#[test]
fn test_mcp_prompt_content_preserves_annotations() {
    let content = json!({
        "type": "resource",
        "resource": {"uri": "file:///raw%20path.md", "mimeType": "text/markdown"},
        "annotations": {"audience": ["user", "assistant"], "priority": 0.75}
    });
    let block = mcp_message_content_to_acp_content_block(
        serde_json::from_value(content).expect("MCP resource should deserialize"),
    );
    assert_eq!(
        serde_json::to_value(block).expect("v2 resource link should serialize"),
        json!({
            "type": "resource_link",
            "name": "file:///raw%20path.md",
            "uri": "file:///raw%20path.md",
            "mimeType": "text/markdown",
            "annotations": {"audience": ["user", "assistant"], "priority": 0.75}
        }),
    );
}

#[test]
fn test_strip_slash_command_prefix_keeps_inline_args() {
    // The bug being guarded against: skill slash invocation used to
    // discard the entire first text block, which threw away anything
    // the user typed on the same line as the command.
    assert_eq!(
        strip_slash_command_prefix("/fix-review #1, #2, #3"),
        "#1, #2, #3",
    );
}

#[test]
fn test_strip_slash_command_prefix_preserves_newlines() {
    // Continuations across newlines are common when users compose
    // structured prompts; the first newline is the command terminator,
    // but everything after it must reach the model verbatim.
    assert_eq!(
        strip_slash_command_prefix("/fix-review\nline 1\nline 2"),
        "line 1\nline 2",
    );
}

#[test]
fn test_strip_slash_command_prefix_command_only_is_empty() {
    assert_eq!(strip_slash_command_prefix("/fix-review"), "");
    assert_eq!(strip_slash_command_prefix("/fix-review "), "");
}

#[test]
fn test_strip_slash_command_prefix_ignores_leading_whitespace() {
    assert_eq!(strip_slash_command_prefix("   /fix-review hello"), "hello",);
}

#[test]
fn test_strip_slash_command_prefix_passes_through_non_command_text() {
    // Defense in depth: if somehow we're called with a non-slash-prefixed
    // block, the safe behavior is to return it unchanged rather than
    // silently mangling unrelated user text.
    assert_eq!(strip_slash_command_prefix("hello world"), "hello world",);
}
