mod agent;
mod agent_behavior;

use super::*;

pub(super) fn ai_page(cx: &App) -> SettingsPage {
    fn general_section() -> [SettingsPageItem; 8] {
        [
            SettingsPageItem::SectionHeader("General"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Disable AI",
                description: "Whether to disable all AI features in Zed.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("disable_ai"),
                    pick: |settings_content| settings_content.project.disable_ai.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.project.disable_ai = value;
                    },
                }),
                metadata: None,
                files: USER | PROJECT,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Threads Sidebar Position",
                description: "Which side of the window the Threads Sidebar appears on.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("agent.threads_sidebar.position"),
                    pick: |settings_content| {
                        settings_content
                            .agent
                            .as_ref()?
                            .threads_sidebar
                            .as_ref()?
                            .position
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .agent
                            .get_or_insert_default()
                            .set_threads_sidebar_position(value);
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Threads Sidebar Default Width",
                description: "Default width of the Threads Sidebar. Changing this setting also updates a manually resized sidebar. Double-click the divider to reset to this width.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("agent.threads_sidebar.default_width"),
                    pick: |settings_content| {
                        settings_content
                            .agent
                            .as_ref()?
                            .threads_sidebar
                            .as_ref()?
                            .default_width
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .agent
                            .get_or_insert_default()
                            .set_threads_sidebar_default_width(value);
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Threads Sidebar Auto Open",
                description: "Whether opening a folder in an existing window automatically opens the Threads Sidebar.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("agent.threads_sidebar.auto_open"),
                    pick: |settings_content| {
                        settings_content
                            .agent
                            .as_ref()?
                            .threads_sidebar
                            .as_ref()?
                            .auto_open
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .agent
                            .get_or_insert_default()
                            .set_threads_sidebar_auto_open(value);
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SubPageLink(SubPageLink {
                title: "LLM Providers".into(),
                r#type: Default::default(),
                json_path: Some("llm_providers"),
                description: Some("Configure natively-included model providers.".into()),
                search_aliases: &[
                    "ai",
                    "amazon",
                    "anthropic",
                    "api key",
                    "azure",
                    "bedrock",
                    "chat",
                    "claude",
                    "copilot",
                    "gemini",
                    "github",
                    "google",
                    "gpt",
                    "grok",
                    "llama",
                    "llm",
                    "lm studio",
                    "mistral",
                    "ollama",
                    "openai",
                    "opencode",
                    "provider",
                    "vercel",
                    "xai",
                ],
                in_json: false,
                files: USER,
                render: render_llm_providers_page,
            }),
            SettingsPageItem::SubPageLink(SubPageLink {
                title: "External Agents".into(),
                r#type: Default::default(),
                json_path: Some("agent_servers"),
                description: Some(
                    "View, add, and remove agents connected through the Agent Client Protocol."
                        .into(),
                ),
                search_aliases: &[
                    "acp",
                    "agent client protocol",
                    "amp",
                    "claude agent",
                    "claude code",
                    "codex",
                    "copilot cli",
                    "cursor",
                    "external agent",
                    "factory droid",
                    "github copilot",
                    "grok build",
                    "junie",
                    "opencode",
                ],
                in_json: false,
                files: USER,
                render: render_external_agents_page,
            }),
            SettingsPageItem::SubPageLink(SubPageLink {
                title: "MCP Servers".into(),
                r#type: Default::default(),
                json_path: Some("context_servers"),
                description: Some(
                    "View, add, configure, and remove Model Context Protocol servers.".into(),
                ),
                search_aliases: &["context server", "mcp", "model context protocol"],
                in_json: false,
                files: USER,
                render: render_mcp_servers_page,
            }),
        ]
    }

    fn edit_prediction_display_sub_section() -> [SettingsPageItem; 1] {
        [SettingsPageItem::SettingItem(SettingItem {
            title: "Display Mode",
            description: "When to show edit predictions previews in buffer. The eager mode displays them inline, while the subtle mode displays them only when holding a modifier key.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("edit_prediction.display_mode"),
                pick: |settings_content| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .as_ref()?
                        .mode
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .get_or_insert_default()
                        .mode = value;
                },
            }),
            metadata: None,
            files: USER,
        })]
    }

    SettingsPage {
        title: "AI",
        items: concat_sections!(
            @vec,
            general_section(),
            agent::agent_configuration_section(cx),
            edit_prediction_language_settings_section(),
            edit_prediction_display_sub_section(),
        )
        .into(),
    }
}

pub(super) fn edit_prediction_language_settings_section() -> [SettingsPageItem; 5] {
    [
        SettingsPageItem::SectionHeader("Edit Predictions"),
        SettingsPageItem::SubPageLink(SubPageLink {
            title: "Configure Providers".into(),
            r#type: Default::default(),
            json_path: Some("edit_predictions.providers"),
            description: Some("Set up different edit prediction providers in complement to Zed's built-in Zeta model.".into()),
            search_aliases: &[],
            in_json: false,
            files: USER,
            render: render_edit_prediction_setup_page
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Data Collection",
            description: "Controls whether Zed may collect training data when using Zed's Edit Predictions. Data is only collected for files in projects detected as open source. The default value uses the preference previously set via the status-bar toggle, or false if no preference has been stored.",
            field: Box::new(SettingField {
                organization_override: Some(|org_settings| {
                    const DATA_COLLECTION_DISABLED: EditPredictionDataCollectionChoice = EditPredictionDataCollectionChoice::No;

                    if !org_settings.edit_prediction.is_feedback_enabled {
                        Some(&DATA_COLLECTION_DISABLED)
                    } else {
                        None
                    }
                }),
                json_path: Some("edit_predictions.allow_data_collection"),
                pick: |settings_content| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .as_ref()?
                        .allow_data_collection
                        .as_ref()
                },
                write: |settings_content, value, _app| {
                    settings_content
                        .project
                        .all_languages
                        .edit_predictions
                        .get_or_insert_default()
                        .allow_data_collection = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Edit Predictions",
            description: "Controls whether edit predictions are shown immediately or manually.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("languages.$(language).show_edit_predictions"),
                pick: |settings_content| {
                    language_settings_field(settings_content, |language| {
                        language.show_edit_predictions.as_ref()
                    })
                },
                write: |settings_content, value, _| {
                    language_settings_field_mut(settings_content, value, |language, value| {
                        language.show_edit_predictions = value;
                    })
                },
            }),
            metadata: None,
            files: USER | PROJECT,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Disable in Language Scopes",
            description: "Disable edit predictions in these language scopes, such as \"comment\" and \"string\". Use \"...\" to add scopes without repeating the inherited list.",
            field: Box::new(
                SettingField {
                    organization_override: None,
                    json_path: Some("languages.$(language).edit_predictions_disabled_in"),
                    pick: |settings_content| {
                        language_settings_field(settings_content, |language| {
                            language.edit_predictions_disabled_in.as_ref()
                        })
                    },
                    write: |settings_content, value, _| {
                        language_settings_field_mut(settings_content, value, |language, value| {
                            language.edit_predictions_disabled_in = value;
                        })
                    },
                }
                .unimplemented(),
            ),
            metadata: None,
            files: USER | PROJECT,
        }),
    ]
}
