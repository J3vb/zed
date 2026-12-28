use crate::{SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn terminal_panel_section() -> [SettingsPageItem; 5] {
    [
        SettingsPageItem::SectionHeader("Terminal Panel"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Terminal Dock",
            description: "Where to dock the terminal panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.dock"),
                pick: |settings_content| settings_content.terminal.as_ref()?.dock.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.terminal.get_or_insert_default().dock = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Starts Open",
            description: "Whether the terminal panel should open on startup.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.starts_open"),
                pick: |settings_content| settings_content.terminal.as_ref()?.starts_open.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .starts_open = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Terminal Panel Flexible Sizing",
            description: "Whether the terminal panel should use flexible (proportional) sizing when docked to the left or right.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.flexible"),
                pick: |settings_content| settings_content.terminal.as_ref()?.flexible.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.terminal.get_or_insert_default().flexible = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Count Badge",
            description: "Show a badge on the terminal panel icon with the count of open terminals.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.show_count_badge"),
                pick: |settings_content| {
                    settings_content
                        .terminal
                        .as_ref()?
                        .show_count_badge
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .show_count_badge = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn outline_panel_section() -> [SettingsPageItem; 12] {
    [
        SettingsPageItem::SectionHeader("Outline Panel"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Outline Panel Button",
            description: "Show the outline panel button in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.button"),
                pick: |settings_content| settings_content.outline_panel.as_ref()?.button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Outline Panel Dock",
            description: "Where to dock the outline panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.dock"),
                pick: |settings_content| settings_content.outline_panel.as_ref()?.dock.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.outline_panel.get_or_insert_default().dock = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Outline Panel Default Width",
            description: "Default width of the outline panel in pixels.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.default_width"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .default_width
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .default_width = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "File Icons",
            description: "Show file icons in the outline panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.file_icons"),
                pick: |settings_content| {
                    settings_content.outline_panel.as_ref()?.file_icons.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .file_icons = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Folder Indicator",
            description: "What to show for directories in the outline panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.folder_indicator"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .folder_indicator
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .folder_indicator = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Git Status",
            description: "Show the Git status in the outline panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.git_status"),
                pick: |settings_content| {
                    settings_content.outline_panel.as_ref()?.git_status.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .git_status = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Indent Size",
            description: "Amount of indentation for nested items.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.indent_size"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .indent_size
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .indent_size = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Reveal Entries",
            description: "Whether to reveal when a corresponding outline entry becomes active.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.auto_reveal_entries"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .auto_reveal_entries
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .auto_reveal_entries = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Fold Directories",
            description: "Whether to fold directories automatically when a directory contains only one subdirectory.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.auto_fold_dirs"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .auto_fold_dirs
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .auto_fold_dirs = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            files: USER,
            title: "Show Indent Guides",
            description: "When to show indent guides in the outline panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.indent_guides.show"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .indent_guides
                        .as_ref()?
                        .show
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .indent_guides
                        .get_or_insert_default()
                        .show = value;
                },
            }),
            metadata: None,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Hide Symbols in Multi-Buffers",
            description: "Whether to hide symbols, excerpts and search matches in the outline panel when a multi-buffer view is active.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("outline_panel.multi_buffer_hide_symbols"),
                pick: |settings_content| {
                    settings_content
                        .outline_panel
                        .as_ref()?
                        .multi_buffer_hide_symbols
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .outline_panel
                        .get_or_insert_default()
                        .multi_buffer_hide_symbols = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
