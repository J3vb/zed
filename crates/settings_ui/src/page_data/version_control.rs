mod git;

use super::*;

pub(super) fn version_control_page() -> SettingsPage {
    fn git_blame_view_section() -> [SettingsPageItem; 3] {
        [
            SettingsPageItem::SectionHeader("Git Blame View"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Date Style",
                description: "Show relative or absolute dates in the blame gutter.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.blame.date_style"),
                    pick: |content| content.git.as_ref()?.blame.as_ref()?.date_style.as_ref(),
                    write: |content, value, _| {
                        content
                            .git
                            .get_or_insert_default()
                            .blame
                            .get_or_insert_default()
                            .date_style = value
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Avatar",
                description: "Show the avatar of the author of the commit.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.blame.show_avatar"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .blame
                            .as_ref()?
                            .show_avatar
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .blame
                            .get_or_insert_default()
                            .show_avatar = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    fn branch_picker_section() -> [SettingsPageItem; 3] {
        [
            SettingsPageItem::SectionHeader("Branch Picker"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Date Style",
                description: "Show relative or absolute dates in the branch picker.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.branch_picker.date_style"),
                    pick: |content| {
                        content
                            .git
                            .as_ref()?
                            .branch_picker
                            .as_ref()?
                            .date_style
                            .as_ref()
                    },
                    write: |content, value, _| {
                        content
                            .git
                            .get_or_insert_default()
                            .branch_picker
                            .get_or_insert_default()
                            .date_style = value
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Author Name",
                description: "Show author name as part of the commit information in branch picker.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.branch_picker.show_author_name"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .branch_picker
                            .as_ref()?
                            .show_author_name
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .branch_picker
                            .get_or_insert_default()
                            .show_author_name = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    fn stash_picker_section() -> [SettingsPageItem; 2] {
        [
            SettingsPageItem::SectionHeader("Stash Picker"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Date Style",
                description: "Show relative or absolute dates in the stash picker.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.stash_picker.date_style"),
                    pick: |content| {
                        content
                            .git
                            .as_ref()?
                            .stash_picker
                            .as_ref()?
                            .date_style
                            .as_ref()
                    },
                    write: |content, value, _| {
                        content
                            .git
                            .get_or_insert_default()
                            .stash_picker
                            .get_or_insert_default()
                            .date_style = value
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    fn git_graph_section() -> [SettingsPageItem; 2] {
        [
            SettingsPageItem::SectionHeader("Git Graph"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Date Style",
                description: "Show relative or absolute dates in graph rows.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git_graph.date_style"),
                    pick: |content| content.git_graph.as_ref()?.date_style.as_ref(),
                    write: |content, value, _| {
                        content.git_graph.get_or_insert_default().date_style = value
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    fn git_hunks_section() -> [SettingsPageItem; 5] {
        [
            SettingsPageItem::SectionHeader("Git Hunks"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Hunk Style",
                description: "How Git hunks are displayed visually in the editor.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.hunk_style"),
                    pick: |settings_content| settings_content.git.as_ref()?.hunk_style.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.git.get_or_insert_default().hunk_style = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Diff Base",
                description: "Whether git features show changes relative to HEAD (uncommitted changes) or to the default branch (all changes on the current branch).",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.diff_base"),
                    pick: |settings_content| settings_content.git.as_ref()?.diff_base.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.git.get_or_insert_default().diff_base = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Path Style",
                description: "Should the name or path be displayed first in the git view.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.path_style"),
                    pick: |settings_content| settings_content.git.as_ref()?.path_style.as_ref(),
                    write: |settings_content, value, _| {
                        settings_content.git.get_or_insert_default().path_style = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Stage/Restore Buttons",
                description: "Whether to show the stage and restore buttons on diff hunks.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.show_stage_restore_buttons"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .show_stage_restore_buttons
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .show_stage_restore_buttons = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    fn commit_view_section() -> [SettingsPageItem; 4] {
        [
            SettingsPageItem::SectionHeader("Git Commit View"),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Expand Description by Default",
                description: "Whether newly opened commit views show the full commit description.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.commit_view.expand_description"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .commit_view
                            .as_ref()?
                            .expand_description
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .commit_view
                            .get_or_insert_default()
                            .expand_description = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Expand Files by Default",
                description: "Whether newly opened commit views expand every changed file.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.commit_view.expand_files"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .commit_view
                            .as_ref()?
                            .expand_files
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .commit_view
                            .get_or_insert_default()
                            .expand_files = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
            SettingsPageItem::SettingItem(SettingItem {
                title: "Show Full File by Default",
                description: "Whether newly opened file diffs show the full file instead of changes only.",
                field: Box::new(SettingField {
                    organization_override: None,
                    json_path: Some("git.file_diff.show_full_file"),
                    pick: |settings_content| {
                        settings_content
                            .git
                            .as_ref()?
                            .file_diff
                            .as_ref()?
                            .show_full_file
                            .as_ref()
                    },
                    write: |settings_content, value, _| {
                        settings_content
                            .git
                            .get_or_insert_default()
                            .file_diff
                            .get_or_insert_default()
                            .show_full_file = value;
                    },
                }),
                metadata: None,
                files: USER,
            }),
        ]
    }

    SettingsPage {
        title: "Version Control",
        items: concat_sections![
            git::git_integration_section(),
            git::git_gutter_section(),
            git::inline_git_blame_section(),
            git_blame_view_section(),
            branch_picker_section(),
            stash_picker_section(),
            commit_view_section(),
            git_graph_section(),
            git_hunks_section(),
        ],
    }
}
