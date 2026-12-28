use crate::pages::{
    render_sandbox_settings_page, render_skills_setup_page, render_tool_permissions_setup_page,
};
use crate::{
    PROJECT, SettingField, SettingItem, SettingsFieldMetadata, SettingsPageItem, SubPageLink, USER,
};
use gpui::App;

pub(super) fn agent_configuration_section(_cx: &App) -> Box<[SettingsPageItem]> {
    let mut items = vec![SettingsPageItem::SectionHeader("Agent Configuration")];

    items.extend([
        SettingsPageItem::SubPageLink(SubPageLink {
            title: "Skills".into(),
            r#type: Default::default(),
            json_path: Some(zed_actions::AGENT_SKILLS_SETTINGS_PATH),
            description: Some("View and manage agent skills installed globally or in project worktrees.".into()),
            search_aliases: &["agent skill", "agent skills", "custom instructions", "skill", "skills"],
            in_json: false,
            files: USER | PROJECT,
            render: render_skills_setup_page,
        }),
        SettingsPageItem::SubPageLink(SubPageLink {
            title: "Sandbox".into(),
            r#type: Default::default(),
            json_path: Some(zed_actions::AGENT_SANDBOX_SETTINGS_PATH),
            description: Some(
                "Review and change the elevated terminal sandbox permissions that are always allowed without prompting."
                    .into(),
            ),
            search_aliases: &[
                "allow",
                "domain",
                "filesystem",
                "network",
                "sandbox",
                "unsandboxed",
                "permissions",
            ],
            in_json: true,
            files: USER,
            render: render_sandbox_settings_page,
        }),
        SettingsPageItem::SubPageLink(SubPageLink {
            title: "Tool Permissions".into(),
            r#type: Default::default(),
            json_path: Some("agent.tool_permissions"),
            description: Some("Set up regex patterns to auto-allow, auto-deny, or always request confirmation, for specific tool inputs.".into()),
            search_aliases: &[],
            in_json: true,
            files: USER,
            render: render_tool_permissions_setup_page,
        }),
    ]);

    items.extend(super::agent_behavior::settings());

    items.extend([
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Compact",
            description: "Automatically compact the agent's context when it grows too large, summarizing earlier messages to free up room in the model's context window.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.auto_compact.enabled"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .auto_compact
                        .as_ref()?
                        .enabled
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .auto_compact
                        .get_or_insert_default()
                        .enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Compact Threshold",
            description: "When auto compaction runs. A percentage string like \"90%\" is measured against the context window. A positive integer is the number of used tokens to compact after. A negative integer is the number of tokens remaining in the context window before compacting.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("agent.auto_compact.threshold"),
                pick: |settings_content| {
                    settings_content
                        .agent
                        .as_ref()?
                        .auto_compact
                        .as_ref()?
                        .threshold
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content
                        .agent
                        .get_or_insert_default()
                        .auto_compact
                        .get_or_insert_default()
                        .threshold = value;
                },
            }),
            metadata: Some(Box::new(SettingsFieldMetadata {
                placeholder: Some("90%"),
                ..Default::default()
            })),
            files: USER,
        }),
    ]);

    items.into_boxed_slice()
}
