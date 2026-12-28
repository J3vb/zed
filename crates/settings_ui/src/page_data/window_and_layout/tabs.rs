use crate::{SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn tab_bar_section() -> [SettingsPageItem; 9] {
    [
        SettingsPageItem::SectionHeader("Tab Bar"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Tab Bar",
            description: "Show the tab bar in the editor.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tab_bar.show"),
                pick: |settings_content| settings_content.tab_bar.as_ref()?.show.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.tab_bar.get_or_insert_default().show = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Git Status In Tabs",
            description: "Show the Git file status on a tab item.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.git_status"),
                pick: |settings_content| settings_content.tabs.as_ref()?.git_status.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.tabs.get_or_insert_default().git_status = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show File Icons In Tabs",
            description: "Show the file icon for a tab.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.file_icons"),
                pick: |settings_content| settings_content.tabs.as_ref()?.file_icons.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.tabs.get_or_insert_default().file_icons = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Tab Close Position",
            description: "Position of the close button in a tab.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.close_position"),
                pick: |settings_content| settings_content.tabs.as_ref()?.close_position.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.tabs.get_or_insert_default().close_position = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            files: USER,
            title: "Maximum Tabs",
            description: "Maximum open tabs in a pane. Will not close an unsaved tab.",
            // todo(settings_ui): The default for this value is null and it's use in code
            // is complex, so I'm going to come back to this later
            field: Box::new(
                SettingField {
                    organization_override: None,
                    json_path: Some("max_tabs"),
                    pick: |settings_content| settings_content.workspace.max_tabs.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.workspace.max_tabs = value;
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Navigation History Buttons",
            description: "Show the navigation history buttons in the tab bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tab_bar.show_nav_history_buttons"),
                pick: |settings_content| {
                    settings_content
                        .tab_bar
                        .as_ref()?
                        .show_nav_history_buttons
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .tab_bar
                        .get_or_insert_default()
                        .show_nav_history_buttons = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Tab Bar Buttons",
            description: "Show the tab bar buttons (New, Split Pane, Zoom).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tab_bar.show_tab_bar_buttons"),
                pick: |settings_content| {
                    settings_content
                        .tab_bar
                        .as_ref()?
                        .show_tab_bar_buttons
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .tab_bar
                        .get_or_insert_default()
                        .show_tab_bar_buttons = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Pinned Tabs Layout",
            description: "Show pinned tabs in a separate row above unpinned tabs.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tab_bar.show_pinned_tabs_in_separate_row"),
                pick: |settings_content| {
                    settings_content
                        .tab_bar
                        .as_ref()?
                        .show_pinned_tabs_in_separate_row
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .tab_bar
                        .get_or_insert_default()
                        .show_pinned_tabs_in_separate_row = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn tab_settings_section() -> [SettingsPageItem; 4] {
    [
        SettingsPageItem::SectionHeader("Tab Settings"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Activate On Close",
            description: "What to do after closing the current tab.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.activate_on_close"),
                pick: |settings_content| settings_content.tabs.as_ref()?.activate_on_close.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .tabs
                        .get_or_insert_default()
                        .activate_on_close = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Tab Show Diagnostics",
            description: "Which files containing diagnostic errors/warnings to mark in the tabs.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.show_diagnostics"),
                pick: |settings_content| settings_content.tabs.as_ref()?.show_diagnostics.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .tabs
                        .get_or_insert_default()
                        .show_diagnostics = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Close Button",
            description: "Controls the appearance behavior of the tab's close button.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("tabs.show_close_button"),
                pick: |settings_content| settings_content.tabs.as_ref()?.show_close_button.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .tabs
                        .get_or_insert_default()
                        .show_close_button = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn preview_tabs_section() -> [SettingsPageItem; 8] {
    [
        SettingsPageItem::SectionHeader("Preview Tabs"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Preview Tabs Enabled",
            description: "Show opened editors as preview tabs.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enabled"),
                pick: |settings_content| settings_content.preview_tabs.as_ref()?.enabled.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Preview From Project Panel",
            description: "Whether to open tabs in preview mode when opened from the project panel with a single click or the Open action.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_preview_from_project_panel"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_preview_from_project_panel
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_preview_from_project_panel = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Preview From File Finder",
            description: "Whether to open tabs in preview mode when selected from the file finder.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_preview_from_file_finder"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_preview_from_file_finder
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_preview_from_file_finder = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Preview From Multibuffer",
            description: "Whether to open tabs in preview mode when opened from a multibuffer.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_preview_from_multibuffer"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_preview_from_multibuffer
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_preview_from_multibuffer = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Preview Multibuffer From Code Navigation",
            description: "Whether to open tabs in preview mode when code navigation is used to open a multibuffer.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_preview_multibuffer_from_code_navigation"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_preview_multibuffer_from_code_navigation
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_preview_multibuffer_from_code_navigation = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Preview File From Code Navigation",
            description: "Whether to open tabs in preview mode when code navigation is used to open a single file.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_preview_file_from_code_navigation"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_preview_file_from_code_navigation
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_preview_file_from_code_navigation = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enable Keep Preview On Code Navigation",
            description: "Whether to keep tabs in preview mode when code navigation is used to navigate away from them. If `enable_preview_file_from_code_navigation` or `enable_preview_multibuffer_from_code_navigation` is also true, the new tab may replace the existing one.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("preview_tabs.enable_keep_preview_on_code_navigation"),
                pick: |settings_content| {
                    settings_content
                        .preview_tabs
                        .as_ref()?
                        .enable_keep_preview_on_code_navigation
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .preview_tabs
                        .get_or_insert_default()
                        .enable_keep_preview_on_code_navigation = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
