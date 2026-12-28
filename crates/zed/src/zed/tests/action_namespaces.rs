use super::*;
use pretty_assertions::assert_eq;

/// Checks that action namespaces are the expected set. The purpose of this is to prevent typos
/// and let you know when introducing a new namespace.
#[gpui::test]
async fn test_action_namespaces(cx: &mut gpui::TestAppContext) {
    use itertools::Itertools;

    init_keymap_test(cx);
    cx.update(|cx| {
        let all_actions = cx.all_action_names();

        let mut actions_without_namespace = Vec::new();
        let all_namespaces = all_actions
            .iter()
            .filter_map(|action_name| {
                let namespace = action_name
                    .split("::")
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .skip(1)
                    .rev()
                    .join("::");
                if namespace.is_empty() {
                    actions_without_namespace.push(*action_name);
                }
                if &namespace == "test_only" || &namespace == "stories" {
                    None
                } else {
                    Some(namespace)
                }
            })
            .sorted()
            .dedup()
            .collect::<Vec<_>>();
        assert_eq!(actions_without_namespace, Vec::<&str>::new());

        let expected_namespaces = vec![
            "action",
            "activity_indicator",
            "agent",
            "agents_sidebar",
            "app_menu",
            "assistant",
            "assistant2",
            "auto_update",
            "branch_picker",
            "bedrock",
            "branches",
            "buffer_search",
            "call_hierarchy",
            "channel_modal",
            "cli",
            "client",
            "collab",
            "collab_panel",
            "command_palette",
            "console",
            "context_server",
            "copilot",
            "copilot_edit_predictions",
            "debug_panel",
            "debugger",
            "dev",
            "diagnostics",
            "edit_prediction",
            "editor",
            "encoding_selector",
            "feedback",
            "file_finder",
            "git",
            "git_graph",
            "git_panel",
            "git_picker",
            "go_to_line",
            "highlights_tree_view",
            "icon_theme_selector",
            "image_viewer",
            "journal",
            "keymap_editor",
            "keystroke_input",
            "language_selector",
            "left_menu",
            "welcome",
            "line_ending_selector",
            "lsp_command_selector",
            "lsp_tool",
            "markdown",
            "menu",
            "multi_workspace",
            "new_process_modal",
            "notebook",
            "onboarding",
            "outline",
            "outline_panel",
            "pane",
            "picker",
            "project_bookmarks",
            "project_panel",
            "project_search",
            "project_symbols",
            "projects",
            "recent_projects",
            "remote_debug",
            "repl",
            "search",
            "second_brain",
            "settings_editor",
            "settings_profile_selector",
            "skill_creator",
            "snippets",
            "stash_picker",
            "svg",
            "syntax_tree_view",
            "tab_switcher",
            "tabular_data",
            "task",
            "terminal",
            "terminal_panel",
            "text_finder",
            "theme",
            "theme_selector",
            "toast",
            "toolchain",
            "variable_list",
            "vim",
            "which_key",
            "window",
            "workspace",
            "worktree_picker",
            "zed",
            "zed_actions",
            "zed_predict_onboarding",
            "zeta",
        ];
        assert_eq!(
            all_namespaces,
            expected_namespaces
                .into_iter()
                .map(|namespace| namespace.to_string())
                .sorted()
                .collect::<Vec<_>>()
        );
    });
}
