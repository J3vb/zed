mod editing;
mod gutter_and_toolbar;
mod interaction;
mod scrollbar_and_minimap;
mod vim;

use super::*;

pub(super) fn editor_page() -> SettingsPage {
    let items = concat_sections!(
        editing::auto_save_section(),
        editing::which_key_section(),
        editing::multibuffer_section(),
        interaction::scrolling_section(),
        interaction::signature_help_section(),
        interaction::hover_popover_section(),
        interaction::drag_and_drop_selection_section(),
        gutter_and_toolbar::gutter_section(),
        scrollbar_and_minimap::scrollbar_section(),
        scrollbar_and_minimap::minimap_section(),
        gutter_and_toolbar::toolbar_section(),
        vim::vim_settings_section(),
        language_settings_data(),
    );

    SettingsPage {
        title: "Editor",
        items,
    }
}
