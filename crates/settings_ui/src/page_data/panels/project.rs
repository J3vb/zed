use super::dynamic_variants;
use crate::{DynamicItem, SettingField, SettingItem, SettingsPageItem, USER};
use strum::IntoDiscriminant as _;

pub(super) fn layout() -> [SettingsPageItem; 14] {
    [
        SettingsPageItem::SectionHeader("Project Panel"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Project Panel Dock",
            description: "Where to dock the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.dock"),
                pick: |settings_content| settings_content.project_panel.as_ref()?.dock.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.project_panel.get_or_insert_default().dock = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Project Panel Default Width",
            description: "Default width of the project panel in pixels.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.default_width"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .default_width
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .default_width = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::DynamicItem(DynamicItem {
            discriminant: SettingItem {
                title: "Project Panel Title Tooltips Delay",
                description: "Delay in milliseconds before tooltips appear for project panel titles.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("project_panel.title_tooltip_delay$"),
                    pick: |settings_content| {
                        Some(
                            &dynamic_variants::<settings::ProjectPanelTitleTooltipDelay>()
                                [settings_content
                                    .project_panel
                                    .as_ref()?
                                    .title_tooltip_delay
                                    .as_ref()?
                                    .discriminant()
                                    as usize],
                        )
                    },
                    write: |settings_content, value, _| {
                        let project_panel =
                            settings_content.project_panel.get_or_insert_default();
                        project_panel.title_tooltip_delay = value.map(|value| match value {
                            settings::ProjectPanelTitleTooltipDelayDiscriminants::Default => {
                                settings::ProjectPanelTitleTooltipDelay::Default
                            }
                            settings::ProjectPanelTitleTooltipDelayDiscriminants::Disabled => {
                                settings::ProjectPanelTitleTooltipDelay::Disabled
                            }
                            settings::ProjectPanelTitleTooltipDelayDiscriminants::Custom => {
                                let delay = match project_panel.title_tooltip_delay {
                                    Some(settings::ProjectPanelTitleTooltipDelay::Custom(
                                        delay,
                                    )) => settings::DelayMs(delay.0),
                                    _ => settings::DelayMs(1500),
                                };
                                settings::ProjectPanelTitleTooltipDelay::Custom(delay)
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
                        .project_panel
                        .as_ref()?
                        .title_tooltip_delay
                        .as_ref()?
                        .discriminant() as usize,
                )
            },
            fields: dynamic_variants::<settings::ProjectPanelTitleTooltipDelay>()
                .into_iter()
                .map(|variant| match variant {
                    settings::ProjectPanelTitleTooltipDelayDiscriminants::Default => vec![],
                    settings::ProjectPanelTitleTooltipDelayDiscriminants::Disabled => vec![],
                    settings::ProjectPanelTitleTooltipDelayDiscriminants::Custom => {
                        vec![SettingItem {
                            files: USER,
                            title: "Custom Delay",
                            description: "Delay in milliseconds of the project panel title tooltips.",
                            field: Box::new(SettingField {
                                organization_override: None,
                                json_path: Some("project_panel.title_tooltip_delay"),
                                pick: |settings_content| match settings_content
                                    .project_panel
                                    .as_ref()
                                    .and_then(|project_panel| {
                                        project_panel.title_tooltip_delay.as_ref()
                                    }) {
                                    Some(settings::ProjectPanelTitleTooltipDelay::Custom(
                                        value,
                                    )) => Some(value),
                                    _ => None,
                                },
                                write: |settings_content, value, _| {
                                    let Some(value) = value else {
                                        return;
                                    };
                                    if let Some(
                                        settings::ProjectPanelTitleTooltipDelay::Custom(width),
                                    ) = settings_content.project_panel.as_mut().and_then(
                                        |project_panel| {
                                            project_panel.title_tooltip_delay.as_mut()
                                        },
                                    ) {
                                        *width = value;
                                    }
                                },
                            }),
                            metadata: None,
                        }]
                    }
                })
                .collect(),
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Hide .gitignore",
            description: "Whether to hide the gitignore entries in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.hide_gitignore"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .hide_gitignore
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .hide_gitignore = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Entry Spacing",
            description: "Spacing between worktree entries in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.entry_spacing"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .entry_spacing
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .entry_spacing = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "File Icons",
            description: "Show file icons in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.file_icons"),
                pick: |settings_content| {
                    settings_content.project_panel.as_ref()?.file_icons.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .file_icons = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Folder Indicator",
            description: "What to show for directories in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.folder_indicator"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .folder_indicator
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .folder_indicator = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Git Status",
            description: "Show the Git status in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.git_status"),
                pick: |settings_content| {
                    settings_content.project_panel.as_ref()?.git_status.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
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
                json_path: Some("project_panel.indent_size"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .indent_size
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .indent_size = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Reveal Entries",
            description: "Whether to reveal entries in the project panel automatically when a corresponding project entry becomes active.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.auto_reveal_entries"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .auto_reveal_entries
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .auto_reveal_entries = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Starts Open",
            description: "Whether the project panel should open on startup.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.starts_open"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .starts_open
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .starts_open = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Fold Directories",
            description: "Whether to fold directories automatically and show compact folders when a directory has only one subdirectory inside.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.auto_fold_dirs"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .auto_fold_dirs
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .auto_fold_dirs = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Bold Folder Labels",
            description: "Whether to show folder names with bold text in the project panel.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("project_panel.bold_folder_labels"),
                pick: |settings_content| {
                    settings_content
                        .project_panel
                        .as_ref()?
                        .bold_folder_labels
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project_panel
                        .get_or_insert_default()
                        .bold_folder_labels = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
