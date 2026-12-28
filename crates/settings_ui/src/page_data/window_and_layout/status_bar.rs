use crate::{SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn status_bar_section() -> [SettingsPageItem; 13] {
    [
        SettingsPageItem::SectionHeader("Status Bar"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Project Panel Button",
            description: "Show the project panel button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.button"),
                pick: |settings_content| settings_content.project_panel.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Active Language Button",
            description: "Show the active language button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.active_language_button"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .active_language_button
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .active_language_button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Active Encoding Button",
            description: "Control when to show the active encoding in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.active_encoding_button"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .active_encoding_button
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .active_encoding_button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Cursor Position Button",
            description: "Show the cursor position button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.cursor_position_button"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .cursor_position_button
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .cursor_position_button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Line Endings Button",
            description: "Show the active line endings button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.line_endings_button"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .line_endings_button
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .line_endings_button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Pending Keystrokes Indicator",
            description: "Show an indicator while a multi-stroke key binding is pending. If the input has a timeout, a countdown is shown and hovering pauses it. Its binding preview popover is disabled when the which-key menu is enabled.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.pending_keystrokes_indicator"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .pending_keystrokes_indicator
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .pending_keystrokes_indicator = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Terminal Button",
            description: "Show the terminal button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.button"),
                pick: |settings_content| settings_content.terminal.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.terminal.get_or_insert_default().button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Diagnostics Button",
            description: "Show the project diagnostics button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("diagnostics.button"),
                pick: |settings_content| settings_content.diagnostics.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.diagnostics.get_or_insert_default().button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Edit Prediction Button",
            description: "Show the edit prediction button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("edit_predictions.button"),
                pick: |settings_content| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .as_ref()?
                        .button
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .get_or_insert_default()
                        .button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Project Search Button",
            description: "Show the project search button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("search.button"),
                pick: |settings_content| settings_content.editor.search.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .search
                        .get_or_insert_default()
                        .button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Debugger Button",
            description: "Show the debugger button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("debugger.button"),
                pick: |settings_content| settings_content.debugger.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.debugger.get_or_insert_default().button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Active File Name",
            description: "Show the name of the active file in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("status_bar.show_active_file"),
                pick: |settings_content| {
                    settings_content
                        .status_bar
                        .as_ref()?
                        .show_active_file
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .status_bar
                        .get_or_insert_default()
                        .show_active_file = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
