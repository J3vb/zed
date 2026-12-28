use crate::{SettingField, SettingItem, SettingsPageItem, USER};

pub(super) fn scrolling_section() -> [SettingsPageItem; 9] {
    [
        SettingsPageItem::SectionHeader("Scrolling"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Scroll Beyond Last Line",
            description: "Whether the editor will scroll beyond the last line.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("scroll_beyond_last_line"),
                pick: |settings_content| settings_content.editor.scroll_beyond_last_line.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.scroll_beyond_last_line = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Vertical Scroll Margin",
            description: "The number of lines to keep above/below the cursor when auto-scrolling.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("vertical_scroll_margin"),
                pick: |settings_content| settings_content.editor.vertical_scroll_margin.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.vertical_scroll_margin = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Horizontal Scroll Margin",
            description: "The number of characters to keep on either side when scrolling with the mouse.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("horizontal_scroll_margin"),
                pick: |settings_content| settings_content.editor.horizontal_scroll_margin.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.horizontal_scroll_margin = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Scroll Sensitivity",
            description: "Scroll sensitivity multiplier for both horizontal and vertical scrolling.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("scroll_sensitivity"),
                pick: |settings_content| settings_content.editor.scroll_sensitivity.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.scroll_sensitivity = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Mouse Wheel Zoom",
            description: "Whether to zoom the editor font size with the mouse wheel while holding the primary modifier key.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("mouse_wheel_zoom"),
                pick: |settings_content| settings_content.editor.mouse_wheel_zoom.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.mouse_wheel_zoom = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Fast Scroll Sensitivity",
            description: "Fast scroll sensitivity multiplier for both horizontal and vertical scrolling.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("fast_scroll_sensitivity"),
                pick: |settings_content| settings_content.editor.fast_scroll_sensitivity.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.fast_scroll_sensitivity = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Autoscroll On Clicks",
            description: "Whether to scroll when clicking near the edge of the visible text area.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("autoscroll_on_clicks"),
                pick: |settings_content| settings_content.editor.autoscroll_on_clicks.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.autoscroll_on_clicks = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Sticky Scroll",
            description: "Whether to stick scopes to the top of the editor",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("sticky_scroll.enabled"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .sticky_scroll
                        .as_ref()
                        .and_then(|sticky_scroll| sticky_scroll.enabled.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .sticky_scroll
                        .get_or_insert_default()
                        .enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn signature_help_section() -> [SettingsPageItem; 4] {
    [
        SettingsPageItem::SectionHeader("Signature Help"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Auto Signature Help",
            description: "Automatically show a signature help pop-up.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("auto_signature_help"),
                pick: |settings_content| settings_content.editor.auto_signature_help.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.auto_signature_help = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Show Signature Help After Edits",
            description: "Show the signature help pop-up after completions or bracket pairs are inserted.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("show_signature_help_after_edits"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .show_signature_help_after_edits
                        .as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content.editor.show_signature_help_after_edits = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Snippet Sort Order",
            description: "Determines how snippets are sorted relative to other completion items.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("snippet_sort_order"),
                pick: |settings_content| settings_content.editor.snippet_sort_order.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.snippet_sort_order = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn hover_popover_section() -> [SettingsPageItem; 5] {
    [
        SettingsPageItem::SectionHeader("Hover Popover"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enabled",
            description: "Show the informational hover box when moving the mouse over symbols in the editor.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("hover_popover_enabled"),
                pick: |settings_content| settings_content.editor.hover_popover_enabled.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.hover_popover_enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        // todo(settings ui): add units to this number input
        SettingsPageItem::SettingItem(SettingItem {
            title: "Delay",
            description: "Time to wait in milliseconds before showing the informational hover box.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("hover_popover_delay"),
                pick: |settings_content| settings_content.editor.hover_popover_delay.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.hover_popover_delay = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Sticky",
            description: "Whether the hover popover sticks when the mouse moves toward it, allowing interaction with its contents.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("hover_popover_sticky"),
                pick: |settings_content| settings_content.editor.hover_popover_sticky.as_ref(),
                write: |settings_content, value, _| {
                    settings_content.editor.hover_popover_sticky = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        // todo(settings ui): add units to this number input
        SettingsPageItem::SettingItem(SettingItem {
            title: "Hiding Delay",
            description: "Time to wait in milliseconds before hiding the hover popover after the mouse moves away.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("hover_popover_hiding_delay"),
                pick: |settings_content| {
                    settings_content.editor.hover_popover_hiding_delay.as_ref()
                },
                write: |settings_content, value, _| {
                    settings_content.editor.hover_popover_hiding_delay = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}

pub(super) fn drag_and_drop_selection_section() -> [SettingsPageItem; 3] {
    [
        SettingsPageItem::SectionHeader("Drag And Drop Selection"),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Enabled",
            description: "Enable drag and drop selection.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("drag_and_drop_selection.enabled"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .drag_and_drop_selection
                        .as_ref()
                        .and_then(|drag_and_drop| drag_and_drop.enabled.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .drag_and_drop_selection
                        .get_or_insert_default()
                        .enabled = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
        SettingsPageItem::SettingItem(SettingItem {
            title: "Delay",
            description: "Delay in milliseconds before drag and drop selection starts.",
            field: Box::new(SettingField {
                organization_override: None,
                json_path: Some("drag_and_drop_selection.delay"),
                pick: |settings_content| {
                    settings_content
                        .editor
                        .drag_and_drop_selection
                        .as_ref()
                        .and_then(|drag_and_drop| drag_and_drop.delay.as_ref())
                },
                write: |settings_content, value, _| {
                    settings_content
                        .editor
                        .drag_and_drop_selection
                        .get_or_insert_default()
                        .delay = value;
                },
            }),
            metadata: None,
            files: USER,
        }),
    ]
}
