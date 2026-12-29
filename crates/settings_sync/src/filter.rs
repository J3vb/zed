//! What may leave this PC. Anything not listed here stays local, on sending
//! and on receiving, because agents can edit the files in the notes folder.

use serde_json::{Map, Value};

enum Rule {
    All,
    Only(&'static [&'static str]),
    PerLanguage,
}

const LANGUAGE_KEYS: &[&str] = &[
    "allow_rewrap",
    "always_treat_brackets_as_autoclosed",
    "auto_indent",
    "auto_indent_on_paste",
    "colorize_brackets",
    "completions",
    "ensure_final_newline_on_save",
    "extend_comment_on_newline",
    "extend_list_on_newline",
    "format_on_save",
    "hard_tabs",
    "indent_guides",
    "indent_list_on_tab",
    "inlay_hints",
    "line_ending",
    "linked_edits",
    "preferred_line_length",
    "remove_trailing_whitespace_on_save",
    "show_completion_documentation",
    "show_completions_on_input",
    "show_whitespaces",
    "show_wrap_guides",
    "soft_wrap",
    "soft_wrap_indent",
    "tab_size",
    "use_auto_surround",
    "use_autoclose",
    "use_on_type_format",
    "whitespace_map",
    "word_diff_enabled",
    "wrap_guides",
];

const WHOLE_KEYS: &[&str] = &[
    // Look
    "accessible_mode",
    "active_pane_modifiers",
    "agent_buffer_font_family",
    "agent_buffer_font_size",
    "agent_ui_font_family",
    "agent_ui_font_size",
    "buffer_font_fallbacks",
    "buffer_font_family",
    "buffer_font_features",
    "buffer_font_size",
    "buffer_font_weight",
    "buffer_line_height",
    "git_commit_buffer_font_size",
    "icon_theme",
    "mermaid_font_family",
    "reduce_motion",
    "text_rendering_mode",
    "theme",
    "theme_overrides",
    "ui_density",
    "ui_font_fallbacks",
    "ui_font_family",
    "ui_font_features",
    "ui_font_size",
    "ui_font_weight",
    "unnecessary_code_fade",
    // Layout
    "bottom_dock_layout",
    "centered_layout",
    "close_panel_on_toggle",
    "drop_target_size",
    "focus_follows_mouse",
    "fullscreen_mode",
    "outline_panel",
    "pane_split_direction_horizontal",
    "pane_split_direction_vertical",
    "preview_tabs",
    "project_panel",
    "resize_all_panels_in_dock",
    "status_bar",
    "tab_bar",
    "tab_switcher",
    "tabs",
    "title_bar",
    "toolbar",
    "window_decorations",
    "window_title_format",
    "window_title_separator",
    "zoomed_padding",
    // Editor
    "auto_signature_help",
    "autosave",
    "autoscroll_on_clicks",
    "base_keymap",
    "call_hierarchy",
    "close_on_file_delete",
    "code_lens",
    "command_palette",
    "completion_detail_alignment",
    "completion_menu_item_kind",
    "completion_menu_scrollbar",
    "confirm_quit",
    "current_line_highlight",
    "cursor_animation",
    "cursor_blink",
    "cursor_shape",
    "diagnostics_max_severity",
    "diff_view_style",
    "double_click_in_multibuffer",
    "drag_and_drop_selection",
    "excerpt_context_lines",
    "expand_excerpt_lines",
    "fast_scroll_sensitivity",
    "file_finder",
    "go_to_definition_fallback",
    "go_to_definition_scroll_strategy",
    "gutter",
    "helix_mode",
    "hide_mouse",
    "horizontal_scroll_margin",
    "hover_popover_delay",
    "hover_popover_enabled",
    "hover_popover_hiding_delay",
    "hover_popover_sticky",
    "image_viewer",
    "inline_code_actions",
    "line_indicator_format",
    "lsp_document_colors",
    "lsp_highlight_debounce",
    "lsp_results_location",
    "markdown_preview",
    "max_tabs",
    "middle_click_paste",
    "minimap",
    "minimum_contrast_for_highlights",
    "minimum_split_diff_width",
    "mouse_wheel_zoom",
    "multi_cursor_modifier",
    "on_last_window_closed",
    "on_new_window",
    "relative_line_numbers",
    "restore_on_file_reopen",
    "restore_on_startup",
    "reveal_if_open",
    "rounded_selection",
    "scroll_beyond_last_line",
    "scroll_sensitivity",
    "scrollbar",
    "search",
    "search_wrap",
    "seed_search_query_from_cursor",
    "selection_highlight",
    "show_signature_help_after_edits",
    "snippet_sort_order",
    "sticky_scroll",
    "use_smartcase_search",
    "vertical_scroll_margin",
    "vim",
    "vim_mode",
    "when_closing_with_no_tabs",
    "which_key",
];

/// `None` means that the setting stays on this PC.
fn rule(key: &str) -> Option<Rule> {
    if WHOLE_KEYS.contains(&key) || LANGUAGE_KEYS.contains(&key) {
        return Some(Rule::All);
    }
    Some(match key {
        "languages" => Rule::PerLanguage,
        "agent" => Rule::Only(&[
            "button",
            "default_height",
            "default_width",
            "dock",
            "flexible",
            "limit_content_width",
            "max_content_width",
            "threads_sidebar",
        ]),
        "debugger" => Rule::Only(&["button", "default_height", "default_width", "dock"]),
        "diagnostics" => Rule::Only(&["button", "include_warnings", "inline"]),
        "git" => Rule::Only(&[
            "blame",
            "branch_picker",
            "commit_view",
            "date_format",
            "file_diff",
            "git_gutter",
            "gutter_debounce",
            "hunk_style",
            "inline_blame",
            "path_style",
            "show_stage_restore_buttons",
            "stash_picker",
        ]),
        "git_panel" => Rule::Only(&[
            "button",
            "collapse_untracked_diff",
            "commit_editor",
            "commit_title_max_length",
            "date_style",
            "default_width",
            "diff_stats",
            "dock",
            "entry_primary_click_action",
            "file_icons",
            "folder_indicator",
            "group_by",
            "scrollbar",
            "show_count_badge",
            "sort_by",
            "starts_open",
            "status_style",
            "tree_view",
        ]),
        "terminal" => Rule::Only(&[
            "alternate_scroll",
            "blinking",
            "button",
            "copy_on_select",
            "cursor_shape",
            "default_height",
            "default_width",
            "dock",
            "flexible",
            "font_fallbacks",
            "font_family",
            "font_features",
            "font_size",
            "font_weight",
            "keep_selection_on_copy",
            "line_height",
            "max_scroll_history_lines",
            "minimum_contrast",
            "option_as_meta",
            "scroll_multiplier",
            "scrollbar",
            "show_count_badge",
            "starts_open",
            "toolbar",
        ]),
        _ => return None,
    })
}

fn keep_only(value: &Value, keys: &[&str]) -> Option<Value> {
    let kept: Map<String, Value> = value
        .as_object()?
        .iter()
        .filter(|(key, _)| keys.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    (!kept.is_empty()).then(|| Value::Object(kept))
}

pub(crate) fn settings(settings: &Value) -> Map<String, Value> {
    let mut kept = Map::new();
    for (key, value) in settings.as_object().into_iter().flatten() {
        let value = match rule(key) {
            None => None,
            Some(Rule::All) => Some(value.clone()),
            Some(Rule::Only(keys)) => keep_only(value, keys),
            Some(Rule::PerLanguage) => {
                let languages: Map<String, Value> = value
                    .as_object()
                    .into_iter()
                    .flatten()
                    .filter_map(|(name, language)| {
                        Some((name.clone(), keep_only(language, LANGUAGE_KEYS)?))
                    })
                    .collect();
                (!languages.is_empty()).then_some(Value::Object(languages))
            }
        };
        if let Some(value) = value {
            kept.insert(key.clone(), value);
        }
    }
    kept
}

/// Actions that start something, or type into something that can.
fn starts_a_program(action: &str) -> bool {
    matches!(
        action,
        "action::Sequence"
            | "editor::SpawnNearestTask"
            | "terminal::SendKeystroke"
            | "terminal::SendText"
            | "workspace::SendKeystrokes"
            | "zed::OpenBrowser"
            | "zed::OpenZedUrl"
    ) || ["task::", "repl::", "debugger::", "dev::", "vim::Shell"]
        .iter()
        .any(|prefix| action.starts_with(prefix))
}

fn is_plain_argument(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(_) | Value::Number(_) => true,
        // Free text can hold a command or a path. Options such as "up" are one word.
        Value::String(text) => {
            text.len() <= 40
                && text
                    .chars()
                    .all(|character| character.is_ascii_alphanumeric() || character == '_')
        }
        Value::Array(values) => values.iter().all(is_plain_argument),
        Value::Object(values) => values.values().all(is_plain_argument),
    }
}

pub(crate) fn is_shared_action(action: &Value) -> bool {
    match action {
        Value::Null => true,
        Value::String(name) => !starts_a_program(name),
        Value::Array(parts) => match parts.as_slice() {
            [Value::String(name), arguments @ ..] => {
                !starts_a_program(name)
                    && (["editor::", "pane::", "buffer_search::", "project_panel::"]
                        .iter()
                        .any(|prefix| name.starts_with(prefix))
                        || arguments.iter().all(is_plain_argument))
            }
            _ => false,
        },
        Value::Bool(_) | Value::Number(_) | Value::Object(_) => false,
    }
}

/// Also keeps a name from another PC inside the folder it belongs in.
pub(crate) fn is_shared_file_name(name: &str) -> bool {
    name.len() <= 100
        && name.to_ascii_lowercase().ends_with(".json")
        && !name.starts_with(['.', ' '])
        && name.chars().all(|character| {
            character.is_alphanumeric() || matches!(character, ' ' | '-' | '_' | '.' | '+' | '#')
        })
}

#[cfg(test)]
pub(crate) fn shared_keys() -> impl Iterator<Item = &'static str> {
    WHOLE_KEYS.iter().chain(LANGUAGE_KEYS).copied()
}
