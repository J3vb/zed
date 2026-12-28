use crate::{SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn font_section() -> [SettingsPageItem; 6] {
    [
        SettingsPageItem::SectionHeader("Font"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Font Size",
            description: "Font size for terminal text. If not set, defaults to buffer font size.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.font_size"),
                pick: |settings_content| {
                    settings_content
                        .terminal
                        .as_ref()
                        .and_then(|terminal| terminal.font_size.as_ref())
                        .or(settings_content.theme.buffer_font_size.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content.terminal.get_or_insert_default().font_size = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Font Family",
            description: "Font family for terminal text. If not set, defaults to buffer font family.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.font_family"),
                pick: |settings_content| {
                    settings_content
                        .terminal
                        .as_ref()
                        .and_then(|terminal| terminal.font_family.as_ref())
                        .or(settings_content.theme.buffer_font_family.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .font_family = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Font Fallbacks",
            description: "Font fallbacks for terminal text. If not set, defaults to buffer font fallbacks.",
            field: Box::new(
                SettingField {
                    organization_override: None,
                    json_path: Some("terminal.font_fallbacks"),
                    pick: |settings_content| {
                        settings_content
                            .terminal
                            .as_ref()
                            .and_then(|terminal| terminal.font_fallbacks.as_ref())
                            .or(settings_content.theme.buffer_font_fallbacks.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .font_fallbacks = value;
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Font Weight",
            description: "Font weight for terminal text in CSS weight units (100-900).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.font_weight"),
                pick: |settings_content| settings_content.terminal.as_ref()?.font_weight.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .font_weight = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Font Features",
            description: "Font features for terminal text.",
            field: Box::new(
                SettingField {
                    organization_override: None,
                    json_path: Some("terminal.font_features"),
                    pick: |settings_content| {
                        settings_content
                            .terminal
                            .as_ref()
                            .and_then(|terminal| terminal.font_features.as_ref())
                            .or(settings_content.theme.buffer_font_features.as_ref())
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .font_features = value;
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn display_settings_section() -> [SettingsPageItem; 6] {
    [
        SettingsPageItem::SectionHeader("Display Settings"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Line Height",
            description: "Line height for terminal text.",
            field: Box::new(
                SettingField {
                    organization_override: None,
                    json_path: Some("terminal.line_height"),
                    pick: |settings_content| {
                        settings_content.terminal.as_ref()?.line_height.as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .terminal
                            .get_or_insert_default()
                            .line_height = value;
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Cursor Shape",
            description: "Default cursor shape for the terminal (bar, block, underline, or hollow).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.cursor_shape"),
                pick: |settings_content| settings_content.terminal.as_ref()?.cursor_shape.as_ref(),
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .cursor_shape = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Cursor Blinking",
            description: "Sets the cursor blinking behavior in the terminal.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.blinking"),
                pick: |settings_content| settings_content.terminal.as_ref()?.blinking.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.terminal.get_or_insert_default().blinking = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Alternate Scroll",
            description: "Whether alternate scroll mode is active by default (converts mouse scroll to arrow keys in apps like Vim).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.alternate_scroll"),
                pick: |settings_content| {
                    settings_content
                        .terminal
                        .as_ref()?
                        .alternate_scroll
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .alternate_scroll = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Minimum Contrast",
            description: "The minimum APCA perceptual contrast between foreground and background colors (0-106).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("terminal.minimum_contrast"),
                pick: |settings_content| {
                    settings_content
                        .terminal
                        .as_ref()?
                        .minimum_contrast
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .terminal
                        .get_or_insert_default()
                        .minimum_contrast = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
