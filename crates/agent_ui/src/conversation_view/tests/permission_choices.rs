use super::*;

fn flat_allow_deny_options() -> PermissionOptions {
    PermissionOptions::Flat(vec![
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("allow"),
            "Yes",
            acp_v2::PermissionOptionKind::AllowOnce,
        ),
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("deny"),
            "No",
            acp_v2::PermissionOptionKind::RejectOnce,
        ),
    ])
}

fn sandbox_permission_options() -> PermissionOptions {
    PermissionOptions::Flat(vec![
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("allow"),
            "Allow once",
            acp_v2::PermissionOptionKind::AllowOnce,
        ),
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("allow_thread"),
            "Allow for this thread",
            acp_v2::PermissionOptionKind::AllowAlways,
        ),
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("allow_always"),
            "Allow always",
            acp_v2::PermissionOptionKind::AllowAlways,
        ),
        acp_v2::PermissionOption::new(
            acp_v2::PermissionOptionId::new("deny"),
            "Deny",
            acp_v2::PermissionOptionKind::RejectOnce,
        ),
    ])
}

#[test]
fn permission_option_for_action_prefers_explicit_sandbox_allow_always() {
    let options = sandbox_permission_options();

    let option = super::super::permission_option_for_action(
        &options,
        acp_v2::PermissionOptionKind::AllowAlways,
    )
    .unwrap();

    assert_eq!(option.option_id.0.as_ref(), "allow_always");
}

#[test]
fn permission_option_for_action_preserves_other_kind() {
    let kind = acp_v2::PermissionOptionKind::Other("custom_permission".into());
    let options = PermissionOptions::Flat(vec![acp_v2::PermissionOption::new(
        "custom",
        "Custom permission",
        kind.clone(),
    )]);

    let option = super::super::permission_option_for_action(&options, kind.clone())
        .expect("custom permission kind should match");
    let outcome = SelectedPermissionOutcome::new(option.option_id.clone(), option.kind.clone());

    assert_eq!(outcome.option_id, acp_v2::PermissionOptionId::new("custom"));
    assert_eq!(outcome.option_kind, kind);
    assert!(super::super::resolve_outcome_from_selection(&options, None, true).is_none());
}

#[test]
fn resolve_outcome_from_selection_flat_allow_picks_allow_once() {
    let options = flat_allow_deny_options();

    let outcome = super::super::resolve_outcome_from_selection(&options, None, true).unwrap();

    assert_eq!(outcome.option_id.0.as_ref(), "allow");
    assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
}

#[test]
fn resolve_outcome_from_selection_flat_deny_picks_reject_once() {
    let options = flat_allow_deny_options();

    let outcome = super::super::resolve_outcome_from_selection(&options, None, false).unwrap();

    assert_eq!(outcome.option_id.0.as_ref(), "deny");
    assert_eq!(
        outcome.option_kind,
        acp_v2::PermissionOptionKind::RejectOnce
    );
}

#[test]
fn resolve_outcome_from_selection_flat_ignores_selection() {
    let options = flat_allow_deny_options();
    // Flat options never consult the granularity choice, even if one is set.
    let selection = thread_view::PermissionSelection::Choice(42);

    let outcome =
        super::super::resolve_outcome_from_selection(&options, Some(&selection), true).unwrap();

    assert_eq!(outcome.option_id.0.as_ref(), "allow");
}

#[test]
fn resolve_outcome_from_selection_dropdown_defaults_to_last_choice_when_no_selection() {
    let options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".to_string()])
        .build_permission_options();

    let outcome = super::super::resolve_outcome_from_selection(&options, None, true).unwrap();

    // Last choice is "Only this time" → option_id "allow".
    assert_eq!(outcome.option_id.0.as_ref(), "allow");
    assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
}

#[test]
fn resolve_outcome_from_selection_dropdown_uses_selected_choice() {
    let options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".to_string()])
        .build_permission_options();
    let selection = thread_view::PermissionSelection::Choice(0);

    let outcome =
        super::super::resolve_outcome_from_selection(&options, Some(&selection), true).unwrap();

    // Choice 0 = "Always for terminal".
    assert!(outcome.option_id.0.contains("always_allow:terminal"));
    assert_eq!(
        outcome.option_kind,
        acp_v2::PermissionOptionKind::AllowAlways
    );
}

#[test]
fn resolve_outcome_from_selection_dropdown_out_of_range_falls_back_to_last() {
    let options = ToolPermissionContext::new(TerminalTool::NAME, vec!["cargo build".to_string()])
        .build_permission_options();
    let selection = thread_view::PermissionSelection::Choice(999);

    let outcome =
        super::super::resolve_outcome_from_selection(&options, Some(&selection), true).unwrap();

    // choices.get(999) is None, falls back to choices.last() → "Only this time".
    assert_eq!(outcome.option_id.0.as_ref(), "allow");
}

#[test]
fn resolve_outcome_from_selection_pattern_mode_with_empty_checked_falls_back_to_last_choice() {
    // Pipeline commands produce `DropdownWithPatterns`, which is required for
    // `SelectedPatterns` to be meaningful.
    let options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["cargo test 2>&1 | tail".to_string()],
    )
    .build_permission_options();
    assert!(matches!(
        options,
        PermissionOptions::DropdownWithPatterns { .. }
    ));
    // Pattern mode with zero checked patterns: `build_outcome_for_checked_patterns`
    // returns None, so we fall through to `choice_index()` (which is None for
    // `SelectedPatterns`) and default to `choices.last()`.
    let selection = thread_view::PermissionSelection::SelectedPatterns(vec![]);

    let outcome =
        super::super::resolve_outcome_from_selection(&options, Some(&selection), true).unwrap();

    assert_eq!(outcome.option_id.0.as_ref(), "allow");
    assert_eq!(outcome.option_kind, acp_v2::PermissionOptionKind::AllowOnce);
}

#[test]
fn resolve_outcome_from_selection_pattern_mode_with_checked_uses_always_with_params() {
    let options = ToolPermissionContext::new(
        TerminalTool::NAME,
        vec!["cargo test 2>&1 | tail".to_string()],
    )
    .build_permission_options();
    assert!(matches!(
        options,
        PermissionOptions::DropdownWithPatterns { .. }
    ));
    let selection = thread_view::PermissionSelection::SelectedPatterns(vec![0]);

    let outcome =
        super::super::resolve_outcome_from_selection(&options, Some(&selection), true).unwrap();

    assert_eq!(
        outcome.option_kind,
        acp_v2::PermissionOptionKind::AllowAlways
    );
    assert!(
        outcome.params.is_some(),
        "checked patterns should attach terminal params"
    );
}
