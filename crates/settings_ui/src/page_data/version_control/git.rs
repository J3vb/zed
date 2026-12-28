use crate::{DynamicItem, SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn git_integration_section() -> [SettingsPageItem; 4] {
    [
        SettingsPageItem::SectionHeader("Git Integration"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Date Format",
            description: "Format absolute dates using locale, iso (YYYY-MM-DD HH:MM), or a strftime format such as %Y-%m-%d %H:%M.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.date_format"),
                pick: |content| content.git.as_ref()?.date_format.as_ref(),
                write: |content, value, _| content.git.get_or_insert_default().date_format = value,
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::DynamicItem(DynamicItem {
            discriminant: SettingItem {
                files: USER,
                title: "Disable Git Integration",
                description: "Disable all Git integration features in Zed.",
                field: Box::new(SettingField::<bool> {
                    organization_override: None,
                    json_path: Some("git.disable_git"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .enabled
                            .as_ref()?
                            .disable_git
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .enabled
                            .get_or_insert_default()
                            .disable_git = value;
                    },
                }),
                metadata: None,
            },
            pick_discriminant: |settings_content| {
                let disabled = settings_content
                    .git
                    .as_ref()?
                    .enabled
                    .as_ref()?
                    .disable_git
                    .unwrap_or(false);
                Some(if disabled { 0 } else { 1 })
            },
            fields: vec![
                vec![],
                vec![
                    SettingItem {
                        files: USER,
                        title: "Enable Git Status",
                        description: "Show Git status information in the editor.",
                        field: Box::new(SettingField::<bool> {
                            organization_override: None,
                            json_path: Some("git.enable_status"),
                            pick: |settings_content| {
                                settings_content
                                    .git
                                    .as_ref()?
                                    .enabled
                                    .as_ref()?
                                    .enable_status
                                    .as_ref()
                            },
                            write: |settings_content, value, _| {
                                settings_content
                                    .git
                                    .get_or_insert_default()
                                    .enabled
                                    .get_or_insert_default()
                                    .enable_status = value;
                            },
                        }),
                        metadata: None,
                    },
                    SettingItem {
                        files: USER,
                        title: "Enable Git Diff",
                        description: "Show Git diff information in the editor.",
                        field: Box::new(SettingField::<bool> {
                            organization_override: None,
                            json_path: Some("git.enable_diff"),
                            pick: |settings_content| {
                                settings_content
                                    .git
                                    .as_ref()?
                                    .enabled
                                    .as_ref()?
                                    .enable_diff
                                    .as_ref()
                            },
                            write: |settings_content, value, _| {
                                settings_content
                                    .git
                                    .get_or_insert_default()
                                    .enabled
                                    .get_or_insert_default()
                                    .enable_diff = value;
                            },
                        }),
                        metadata: None,
                    },
                ],
            ],
        }),
        SettingsPageItem::DynamicItem(DynamicItem {
            discriminant: SettingItem {
                files: USER,
                title: "Auto Fetch",
                description: "Automatically fetch the default branch's remote and the current branch's upstream remote.",
                field: Box::new(SettingField::<bool> {
                    organization_override: None,
                    json_path: Some("git.auto_fetch.enabled"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .auto_fetch
                            .as_ref()?
                            .enabled
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .auto_fetch
                            .get_or_insert_default()
                            .enabled = value;
                    },
                }),
                metadata: None,
            },
            pick_discriminant: |settings_content| {
                Some(
                    *settings_content
                        .git
                        .as_ref()?
                        .auto_fetch
                        .as_ref()?
                        .enabled
                        .as_ref()? as usize,
                )
            },
            fields: vec![
                vec![],
                vec![SettingItem {
                    files: USER,
                    title: "Auto Fetch Interval",
                    description: "How long to wait between automatic fetches, in seconds. (min: 15)",
                    field: Box::new(SettingField::<u64> {
                        organization_override: None,
                        json_path: Some("git.auto_fetch.interval_secs"),
                        pick: |settings_content| {
                            settings_content
                                .git
                                .as_ref()?
                                .auto_fetch
                                .as_ref()?
                                .interval_secs
                                .as_ref()
                        },
                        write: |settings_content, value, _| {
                            settings_content
                                .git
                                .get_or_insert_default()
                                .auto_fetch
                                .get_or_insert_default()
                                .interval_secs = value;
                        },
                    }),
                    metadata: None,
                }],
            ],
        }),
    ]
}

pub(super) fn git_gutter_section() -> [SettingsPageItem; 3] {
    [
        SettingsPageItem::SectionHeader("Git Gutter"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Visibility",
            description: "Control whether Git status is shown in the editor's gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.git_gutter"),
                pick: |settings_content| settings_content.git.as_ref()?.git_gutter.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.git.get_or_insert_default().git_gutter = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        // todo(settings_ui): Figure out the right default for this value in default.json
        SettingsPageItem::SettingItem(SettingItem {
            title: "Debounce",
            description: "Debounce threshold in milliseconds after which changes are reflected in the Git gutter.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.gutter_debounce"),
                pick: |settings_content| settings_content.git.as_ref()?.gutter_debounce.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.git.get_or_insert_default().gutter_debounce = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn inline_git_blame_section() -> [SettingsPageItem; 7] {
    [
        SettingsPageItem::SectionHeader("Inline Git Blame"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Date Style",
            description: "Show relative or absolute dates inline and in the status bar.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.inline_blame.date_style"),
                pick: |content| {
                    content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .date_style
                        .as_ref()
                },
                write: |content, value, _| {
                    content
                        .git
                        .get_or_insert_default()
                        .inline_blame
                        .get_or_insert_default()
                        .date_style = value
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::DynamicItem(DynamicItem {
            discriminant: SettingItem {
                title: "Enabled",
                description: "Whether or not to show Git blame data for the currently focused line.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.inline_blame.enabled"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .inline_blame
                            .as_ref()?
                            .enabled
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .inline_blame
                            .get_or_insert_default()
                            .enabled = value;
                    },
                }),
                metadata: None,
                files: USER,
            },
            pick_discriminant: |settings_content| {
                Some(
                    *settings_content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .enabled
                        .as_ref()? as usize,
                )
            },
            fields: vec![
                vec![],
                vec![SettingItem {
                    title: "Location",
                    description: "Where to render Git blame when it is enabled.",
                    field: Box::new(SettingField {
                        organization_override: None,
                        json_path: Some("git.inline_blame.location"),
                        pick: |settings_content| {
                            settings_content
                                .git
                                .as_ref()?
                                .inline_blame
                                .as_ref()?
                                .location
                                .as_ref()
                        },
                        write: |settings_content, value, _| {
                            settings_content
                                .git
                                .get_or_insert_default()
                                .inline_blame
                                .get_or_insert_default()
                                .location = value;
                        },
                    }),
                    metadata: None,
                    files: USER,
                }],
            ],
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Delay",
            description: "The delay after which the inline blame information is shown.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.inline_blame.delay_ms"),
                pick: |settings_content| {
                    settings_content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .delay_ms
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .git
                        .get_or_insert_default()
                        .inline_blame
                        .get_or_insert_default()
                        .delay_ms = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Padding",
            description: "Padding between the end of the source line and the start of the inline blame in columns.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.inline_blame.padding"),
                pick: |settings_content| {
                    settings_content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .padding
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .git
                        .get_or_insert_default()
                        .inline_blame
                        .get_or_insert_default()
                        .padding = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Minimum Column",
            description: "The minimum column number at which to show the inline blame information.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.inline_blame.min_column"),
                pick: |settings_content| {
                    settings_content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .min_column
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .git
                        .get_or_insert_default()
                        .inline_blame
                        .get_or_insert_default()
                        .min_column = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Commit Summary",
            description: "Show commit summary as part of the inline blame.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("git.inline_blame.show_commit_summary"),
                pick: |settings_content| {
                    settings_content
                        .git
                        .as_ref()?
                        .inline_blame
                        .as_ref()?
                        .show_commit_summary
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .git
                        .get_or_insert_default()
                        .inline_blame
                        .get_or_insert_default()
                        .show_commit_summary = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
