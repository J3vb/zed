mod formatting;
mod indentation;
mod miscellaneous;
mod suggestions;

use super::*;

pub(super) fn language_settings_data() -> Box<[SettingsPageItem]> {
    let is_global = active_language().is_none();

    let code_lens_item = [SettingsPageItem::SettingItem(SettingItem {
        title: "Code Lens",
        description: "Whether and how to display code lenses from language servers.",
        field: Box::new(SettingField {
            organization_override: None,
            json_path: Some("code_lens"),
            pick: |settings_content| settings_content.editor.code_lens.as_ref(),
            write: |settings_content, value, _| {
                settings_content.editor.code_lens = value;
            },
        }),
        metadata: None,
        files: USER,
    })];

    let lsp_document_colors_item = [SettingsPageItem::SettingItem(SettingItem {
        title: "LSP Document Colors",
        description: "How to render LSP color previews in the editor.",
        field: Box::new(SettingField {
            organization_override: None,
            json_path: Some("lsp_document_colors"),
            pick: |settings_content| settings_content.editor.lsp_document_colors.as_ref(),
            write: |settings_content, value, _| {
                settings_content.editor.lsp_document_colors = value;
            },
        }),
        metadata: None,
        files: USER,
    })];

    if is_global {
        concat_sections!(
            indentation::indentation_section(),
            indentation::wrapping_section(),
            indentation::indent_guides_section(),
            formatting::formatting_section(),
            formatting::autoclose_section(),
            formatting::whitespace_section(),
            suggestions::completions_section(),
            suggestions::inlay_hints_section(),
            code_lens_item,
            lsp_document_colors_item,
            miscellaneous::tasks_section(),
            miscellaneous::miscellaneous_section(),
            miscellaneous::global_only_miscellaneous_sub_section(),
        )
    } else {
        concat_sections!(
            indentation::indentation_section(),
            indentation::wrapping_section(),
            indentation::indent_guides_section(),
            formatting::formatting_section(),
            formatting::autoclose_section(),
            formatting::whitespace_section(),
            suggestions::completions_section(),
            suggestions::inlay_hints_section(),
            code_lens_item,
            miscellaneous::tasks_section(),
            miscellaneous::miscellaneous_section(),
        )
    }
}
