use crate::{SettingField, SettingItem, SettingsFieldMetadata, SettingsPageItem, USER};

pub(super) fn settings() -> [SettingsPageItem; 17] {
    [
        SettingsPageItem::SettingItem(SettingItem {
            title: "Single File Review",
            description: "When enabled, agent edits will also be displayed in single-file buffers for review.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.single_file_review"),
                pick: |settings_content| {
                    settings_content.agent.as_ref()?.single_file_review.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .single_file_review = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Feedback",
            description: "Show voting thumbs up/down icon buttons for feedback on agent edits.",
            field: Box::new(SettingField {
                organization_override: Some(|org_config| {
                    if org_config.is_agent_thread_feedback_enabled {
                        None
                    } else {
                        Some(&false)
                    }
                }),
                json_path: Some("agent.enable_feedback"),
                pick: |settings_content| settings_content.agent.as_ref()?.enable_feedback.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .enable_feedback = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Notify When Agent Waiting",
            description: "Show operating system notifications when a hidden agent has completed its response or needs confirmation before running a tool action.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.notify_when_agent_waiting"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .notify_when_agent_waiting
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .notify_when_agent_waiting = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Play Sound When Agent Done",
            description: "When to play a sound when the agent has either completed its response, or needs user input.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.play_sound_when_agent_done"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .play_sound_when_agent_done
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .play_sound_when_agent_done = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Prevent Idle Sleep",
            description: "Whether to keep the system awake while agent threads are running.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.prevent_idle_sleep"),
                pick: |settings_content| {
                    settings_content.agent.as_ref()?.prevent_idle_sleep.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .prevent_idle_sleep = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Max Idle Threads",
            description: "Maximum number of idle agent threads with loadable sessions to keep loaded. When the limit is exceeded, the least recently updated threads are unloaded.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.max_idle_retained_threads"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .max_idle_retained_threads
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .max_idle_retained_threads = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Expand Edit Card",
            description: "Whether to have edit cards in the agent panel expanded, showing a Preview of the diff.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.expand_edit_card"),
                pick: |settings_content| settings_content.agent.as_ref()?.expand_edit_card.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .expand_edit_card = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Expand Terminal Card",
            description: "Whether to have terminal cards in the agent panel expanded, showing the whole command output.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.expand_terminal_card"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .expand_terminal_card
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .expand_terminal_card = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Terminal Thread Init Command",
            description: "Command to automatically run when Zed creates a Terminal Thread shell in the agent panel. Runs in your configured shell.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.terminal_init_command"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .terminal_init_command
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .terminal_init_command = value;
                },
            }),
            metadata: Some(Box::new(SettingsFieldMetadata {
                placeholder: Some("e.g. claude"),
                display_confirm_button: true,
                display_clear_button: true,
                confirm_on_focus_out: true,
                treat_missing_text_as_empty: true,
                ..Default::default()
            })),
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Terminal Output Limit (Bytes)",
            description: "Maximum size in bytes of a terminal tool command's output that is sent to the agent, when the command didn't request specific head/tail lines. Output beyond this limit is truncated.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.terminal_output_limit_bytes"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .terminal_output_limit_bytes
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .terminal_output_limit_bytes = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Thinking Display",
            description: "How thinking blocks should be displayed by default. 'Auto' fully expands during streaming, then auto-collapses when done. 'Preview' auto-expands with a height constraint during streaming. 'Always Expanded' shows full content. 'Always Collapsed' keeps them collapsed.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.thinking_display"),
                pick: |settings_content| settings_content.agent.as_ref()?.thinking_display.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .thinking_display = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Cancel Generation On Terminal Stop",
            description: "Whether clicking the stop button on a running terminal tool should also cancel the agent's generation. Note that this only applies to the stop button, not to ctrl+c inside the terminal.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.cancel_generation_on_terminal_stop"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .cancel_generation_on_terminal_stop
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .cancel_generation_on_terminal_stop = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Use Modifier To Send",
            description: "Whether to always use cmd-enter (or ctrl-enter on Linux or Windows) to send messages.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.use_modifier_to_send"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .use_modifier_to_send
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .use_modifier_to_send = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Message Editor Min Lines",
            description: "Minimum number of lines to display in the agent message editor.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.message_editor_min_lines"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .message_editor_min_lines
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .message_editor_min_lines = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Turn Stats",
            description: "Whether to show turn statistics like elapsed time during generation and final turn duration.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.show_turn_stats"),
                pick: |settings_content| settings_content.agent.as_ref()?.show_turn_stats.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .show_turn_stats = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Merge Conflict Indicator",
            description: "Whether to show the merge conflict indicator in the status bar that offers to resolve conflicts using the agent.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.show_merge_conflict_indicator"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .show_merge_conflict_indicator
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .show_merge_conflict_indicator = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto-Generate Thread Titles",
            description: "Whether to automatically generate a title for Zed Agent threads using the summary model. When disabled, titles are only created when manually requested.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.auto_generate_thread_titles"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .auto_generate_thread_titles
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .auto_generate_thread_titles = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
