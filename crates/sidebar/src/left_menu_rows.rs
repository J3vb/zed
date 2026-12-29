use gpui::{AnyElement, App, Context, prelude::*};
use ui::{IconButton, Tooltip, prelude::*};

use crate::{Sidebar, SidebarView, ToggleThreadHistory};

impl Sidebar {
    pub(crate) fn menu_enabled(&self, cx: &App) -> bool {
        self.active_workspace(cx)
            .is_some_and(|workspace| workspace.read(cx).full_area_enabled())
    }

    /// The buttons that sit in the bottom bar when there is no menu.
    pub(crate) fn render_menu_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        let showing_history = matches!(self.view, SidebarView::Archive(..));
        h_flex()
            .flex_1()
            .gap_1()
            .child(self.render_sidebar_toggle_button(cx))
            .child(div().flex_1())
            .child(
                IconButton::new("history", IconName::Clock)
                    .icon_size(IconSize::Small)
                    .toggle_state(showing_history)
                    .tooltip(|_, cx| {
                        Tooltip::for_action("Show Thread History", &ToggleThreadHistory, cx)
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.toggle_archive(&ToggleThreadHistory, window, cx);
                    })),
            )
            .child(self.render_recent_projects_button(cx))
            .into_any_element()
    }

    pub(crate) fn render_menu_top(
        &self,
        show_threads: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.menu_enabled(cx) {
            return None;
        }
        let workspace = self.active_workspace(cx)?;
        let has_query = self.has_filter_query(cx);
        Some(
            v_flex()
                .debug_selector(|| "sidebar-menu".into())
                .child(left_menu::render_top_items(&workspace, cx))
                .when(show_threads, |this| {
                    this.child(
                        div().px_3().pt_2().pb_1().child(
                            Label::new("Other chats")
                                .size(LabelSize::Small)
                                .color(Color::Muted),
                        ),
                    )
                    .child(
                        h_flex()
                            .mx_2()
                            .mb_1p5()
                            .px_2()
                            .h_7()
                            .gap_1p5()
                            .rounded_md()
                            .border_1()
                            .border_color(cx.theme().colors().border_variant)
                            .child(
                                Icon::new(IconName::MagnifyingGlass)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(self.render_filter_input(cx))
                            .when(has_query, |this| {
                                this.child(
                                    IconButton::new("clear_filter", IconName::Close)
                                        .icon_size(IconSize::Small)
                                        .tooltip(Tooltip::text("Clear Search"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.reset_filter_editor_text(window, cx);
                                            this.update_entries(cx);
                                        })),
                                )
                            }),
                    )
                })
                .into_any_element(),
        )
    }

    pub(crate) fn render_menu_bottom(&self, cx: &App) -> Option<AnyElement> {
        if !self.menu_enabled(cx) {
            return None;
        }
        let workspace = self.active_workspace(cx)?;
        Some(left_menu::render_bottom_items(&workspace, cx))
    }
}
