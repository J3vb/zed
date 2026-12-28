use super::dynamic_variants;
use crate::{DynamicItem, SettingField, SettingItem, SettingsPageItem, USER};
use strum::IntoDiscriminant as _;

pub(super) fn gutter_section() -> [SettingsPageItem; 10] {
    [
        SettingsPageItem::SectionHeader("Gutter"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Line Numbers",
            description: "Show line numbers in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.line_numbers"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.line_numbers.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .gutter
                        .get_or_insert_default()
                        .line_numbers = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Relative Line Numbers",
            description: "Controls line number display in the editor's gutter. \"disabled\" shows absolute line numbers, \"enabled\" shows relative line numbers for each absolute line, and \"wrapped\" shows relative line numbers for every line, absolute or wrapped.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("relative_line_numbers"),
                pick: |settings_content| settings_content.editor.relative_line_numbers.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.relative_line_numbers = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Runnables",
            description: "Show runnable buttons in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.runnables"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.runnables.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .gutter
                        .get_or_insert_default()
                        .runnables = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Breakpoints",
            description: "Show breakpoints in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.breakpoints"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.breakpoints.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .gutter
                        .get_or_insert_default()
                        .breakpoints = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Bookmarks",
            description: "Show bookmarks in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.bookmarks"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.bookmarks.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .gutter
                        .get_or_insert_default()
                        .bookmarks = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Folds",
            description: "Show code folding controls in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.folds"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.folds.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content.editor.gutter.get_or_insert_default().folds = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Min Line Number Digits",
            description: "Minimum number of characters to reserve space for in the gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("gutter.min_line_number_digits"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .gutter
                        .as_ref()
                        .and_then(|gutter| gutter.min_line_number_digits.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .gutter
                        .get_or_insert_default()
                        .min_line_number_digits = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::DynamicItem(DynamicItem {
            discriminant: SettingItem {
                title: "Git Gutter Width",
                description: "Width of the git diff indicators in the gutter. Default scales with the buffer font size.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("gutter.git_gutter_width$"),
                    pick: |settings_content| {
                        Some(
                            &dynamic_variants::<settings::GitGutterWidth>()[settings_content
                                .editor
                                .gutter
                                .as_ref()?
                                .git_gutter_width
                                .as_ref()?
                                .discriminant()
                                as usize],
                        )
                    },
                    write: |settings_content, value, _| {
                        let gutter = settings_content.editor.gutter.get_or_insert_default();
                        gutter.git_gutter_width = value.map(|value| match value {
                            settings::GitGutterWidthDiscriminants::Default => {
                                settings::GitGutterWidth::Default
                            }
                            settings::GitGutterWidthDiscriminants::Custom => {
                                let width = match gutter.git_gutter_width {
                                    Some(settings::GitGutterWidth::Custom(width)) => {
                                        settings::PixelSetting(*width)
                                    }
                                    _ => settings::PixelSetting(3.0),
                                };
                                settings::GitGutterWidth::Custom(width)
                            }
                        });
                    },
                }),
                metadata: None,
                files: USER,
            },
            pick_discriminant: |settings_content| {
                Some(
                    settings_content
                        .editor
                        .gutter
                        .as_ref()?
                        .git_gutter_width
                        .as_ref()?
                        .discriminant() as usize,
                )
            },
            fields: dynamic_variants::<settings::GitGutterWidth>()
                .into_iter()
                .map(|variant| match variant {
                    settings::GitGutterWidthDiscriminants::Default => vec![],
                    settings::GitGutterWidthDiscriminants::Custom => vec![SettingItem {
                        files: USER,
                        title: "Custom Width",
                        description: "Width in pixels of the git diff indicators.",
                        field: Box::new(SettingField {
                            organization_override: None,
                            json_path: Some("gutter.git_gutter_width"),
                            pick: |settings_content| match settings_content
                                .editor
                                .gutter
                                .as_ref()
                                .and_then(|gutter| gutter.git_gutter_width.as_ref())
                            {
                                Some(settings::GitGutterWidth::Custom(value)) => Some(value),
                                _ => None,
                            },
                            write: |settings_content, value, _| {
                                let Some(value) = value else {
                                    return;
                                };
                                if let Some(settings::GitGutterWidth::Custom(width)) =
                                    settings_content
                                        .editor
                                        .gutter
                                        .as_mut()
                                        .and_then(|gutter| gutter.git_gutter_width.as_mut())
                                {
                                    *width = value;
                                }
                            },
                        }),
                        metadata: None,
                    }],
                })
                .collect(),
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Inline Code Actions",
            description: "Show code action button at start of buffer line.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("inline_code_actions"),
                pick: |settings_content| settings_content.editor.inline_code_actions.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.inline_code_actions = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn toolbar_section() -> [SettingsPageItem; 6] {
    [
        SettingsPageItem::SectionHeader("Toolbar"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Breadcrumbs",
            description: "Show breadcrumbs.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("toolbar.breadcrumbs"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .toolbar
                        .as_ref()?
                        .breadcrumbs
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .toolbar
                        .get_or_insert_default()
                        .breadcrumbs = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Quick Actions",
            description: "Show quick action buttons (e.g., search, selection, editor controls, etc.).",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("toolbar.quick_actions"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .toolbar
                        .as_ref()?
                        .quick_actions
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .toolbar
                        .get_or_insert_default()
                        .quick_actions = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Selections Menu",
            description: "Show the selections menu in the editor toolbar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("toolbar.selections_menu"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .toolbar
                        .as_ref()?
                        .selections_menu
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .toolbar
                        .get_or_insert_default()
                        .selections_menu = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Agent Review",
            description: "Show agent review buttons in the editor toolbar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("toolbar.agent_review"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .toolbar
                        .as_ref()?
                        .agent_review
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .toolbar
                        .get_or_insert_default()
                        .agent_review = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Code Actions",
            description: "Show code action buttons in the editor toolbar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("toolbar.code_actions"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .toolbar
                        .as_ref()?
                        .code_actions
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .toolbar
                        .get_or_insert_default()
                        .code_actions = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
