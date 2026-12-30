//! Lets one view at a time fill the area below the title bar: a page, the chat
//! panel, or the editor. Off until [`Workspace::enable_full_area`] is called.

use gpui::{
    AnyElement, AnyView, Context, Entity, FocusHandle, Focusable, Render, Window, prelude::*,
};
use std::sync::Arc;
use ui::prelude::*;
use util::ResultExt as _;

use crate::{
    Workspace,
    dock::{DockPosition, Panel, PanelHandle},
};

struct FullAreaPage {
    view: AnyView,
    focus_handle: FocusHandle,
}

pub(crate) struct FullArea {
    chat_panel_name: &'static str,
    chat_open: bool,
    page: Option<FullAreaPage>,
    /// Shows the chat panel together with what belongs to the chat.
    chat_frame: Option<AnyView>,
}

impl Workspace {
    /// Makes the panel `T` and pages take turns with the editor, instead of
    /// sharing the window with it.
    pub fn enable_full_area<T: Panel>(&mut self, cx: &mut Context<Self>) {
        self.full_area = Some(FullArea {
            chat_panel_name: T::persistent_name(),
            chat_open: false,
            page: None,
            chat_frame: None,
        });
        cx.notify();
    }

    /// The view that is shown in place of the chat panel. It has to show that panel.
    pub fn set_chat_frame(&mut self, frame: AnyView, cx: &mut Context<Self>) {
        if let Some(full_area) = &mut self.full_area {
            full_area.chat_frame = Some(frame);
            cx.notify();
        }
    }

    pub fn chat_frame(&self) -> Option<AnyView> {
        self.full_area.as_ref()?.chat_frame.clone()
    }

    pub fn full_area_enabled(&self) -> bool {
        self.full_area.is_some()
    }

    /// Returns whether the page is shown, which needs [`Self::enable_full_area`].
    pub fn show_page<V: Render + Focusable>(
        &mut self,
        page: Entity<V>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(full_area) = &mut self.full_area else {
            return false;
        };
        let focus_handle = page.focus_handle(cx);
        full_area.page = Some(FullAreaPage {
            view: page.into(),
            focus_handle: focus_handle.clone(),
        });
        focus_handle.focus(window, cx);
        cx.notify();
        true
    }

    pub fn page<V: 'static + Render>(&self) -> Option<Entity<V>> {
        let page = self.full_area.as_ref()?.page.as_ref()?;
        page.view.clone().downcast::<V>().ok()
    }

    pub fn has_page(&self) -> bool {
        self.full_area
            .as_ref()
            .is_some_and(|full_area| full_area.page.is_some())
    }

    pub fn close_page(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(page) = self
            .full_area
            .as_mut()
            .and_then(|full_area| full_area.page.take())
        else {
            return;
        };
        if page.focus_handle.contains_focused(window, cx) {
            self.fallback_focus_handle(window, cx).focus(window, cx);
        }
        cx.notify();
    }

    /// Whether the chat takes the place of the editor.
    pub fn chat_fills_area(&self, cx: &App) -> bool {
        self.full_area
            .as_ref()
            .is_some_and(|full_area| full_area.chat_open)
            && self.open_chat_panel(cx).is_some()
    }

    fn open_chat_panel(&self, cx: &App) -> Option<(DockPosition, Arc<dyn PanelHandle>)> {
        let chat_panel_name = self.full_area.as_ref()?.chat_panel_name;
        self.all_docks().into_iter().find_map(|dock| {
            let dock = dock.read(cx);
            let panel = dock.visible_panel()?;
            (panel.persistent_name() == chat_panel_name).then(|| (dock.position(), panel.clone()))
        })
    }

    /// The chat is never shown inside its dock: it fills the area or is hidden.
    pub(crate) fn dock_holds_chat(&self, position: DockPosition, cx: &App) -> bool {
        self.open_chat_panel(cx)
            .is_some_and(|(chat_position, _)| chat_position == position)
    }

    pub(crate) fn chat_hidden_in_dock(&self, position: DockPosition, cx: &App) -> bool {
        self.dock_holds_chat(position, cx) && (self.has_page() || !self.chat_fills_area(cx))
    }

    pub(crate) fn full_area_focus_handle(&self, cx: &App) -> Option<FocusHandle> {
        let page = self.full_area.as_ref()?.page.as_ref();
        if let Some(page) = page {
            return Some(page.focus_handle.clone());
        }
        if !self.chat_fills_area(cx) {
            return None;
        }
        let (_, panel) = self.open_chat_panel(cx)?;
        Some(panel.activation_focus_handle(cx))
    }

    pub(crate) fn full_area_panel_shown(&mut self, panel_name: &str) {
        if let Some(full_area) = &mut self.full_area
            && full_area.chat_panel_name == panel_name
        {
            full_area.chat_open = true;
            full_area.page = None;
        }
    }

    /// Makes room for a dock, or for the editor when `revealed_dock` is `None`.
    pub(crate) fn full_area_reveal(&mut self, revealed_dock: Option<DockPosition>, cx: &App) {
        let chat_revealed =
            revealed_dock.is_some_and(|position| self.dock_holds_chat(position, cx));
        if let Some(full_area) = &mut self.full_area {
            full_area.page = None;
            if chat_revealed {
                full_area.chat_open = true;
            } else if revealed_dock.is_none() {
                full_area.chat_open = false;
            }
        }
    }

    /// Covers the editor instead of replacing it, so the editor can still take focus.
    pub(crate) fn render_full_chat(&self, cx: &App) -> Option<AnyElement> {
        if !self.chat_fills_area(cx) {
            return None;
        }
        let (_, panel) = self.open_chat_panel(cx)?;
        Some(
            div()
                .debug_selector(|| "full-area-chat".into())
                .occlude()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .bg(cx.theme().colors().panel_background)
                .child(self.chat_frame().unwrap_or_else(|| panel.to_any()))
                .into_any_element(),
        )
    }

    pub(crate) fn render_page(&self, cx: &App) -> Option<AnyElement> {
        let page = self.full_area.as_ref()?.page.as_ref()?;
        Some(
            div()
                .debug_selector(|| "full-area-page".into())
                // The editor behind the page has tab stops too. In a group of its own,
                // the next tab stop of a page is never one of those.
                .tab_group()
                .tab_index(isize::MAX)
                .occlude()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .bg(cx.theme().colors().editor_background)
                .child(page.view.clone())
                .into_any_element(),
        )
    }

    pub(crate) fn render_back_to_chat(&self, cx: &App) -> Option<AnyElement> {
        self.open_chat_panel(cx)?;
        let workspace = self.weak_self.clone();
        Some(
            h_flex()
                .flex_none()
                .w_full()
                .px_2()
                .py_1()
                .border_b_1()
                .border_color(cx.theme().colors().border)
                .bg(cx.theme().colors().tab_bar_background)
                .child(
                    Button::new("back-to-thread", "Back to thread")
                        .label_size(LabelSize::Small)
                        .start_icon(
                            Icon::new(IconName::ArrowLeft)
                                .size(IconSize::Small)
                                .color(Color::Muted),
                        )
                        .on_click(move |_, window, cx| {
                            workspace
                                .update(cx, |workspace, cx| workspace.back_to_chat(window, cx))
                                .log_err();
                        }),
                )
                .into_any_element(),
        )
    }

    pub fn back_to_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((position, panel)) = self.open_chat_panel(cx) else {
            return;
        };
        self.full_area_reveal(Some(position), cx);
        panel.activation_focus_handle(cx).focus(window, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        dock::test::TestPanel,
        item::test::{TestItem, TestProjectItem},
    };
    use fs::FakeFs;
    use gpui::{EmptyView, TestAppContext, VisualTestContext};
    use project::Project;

    struct TestPage(FocusHandle);

    impl Focusable for TestPage {
        fn focus_handle(&self, _cx: &App) -> FocusHandle {
            self.0.clone()
        }
    }

    impl Render for TestPage {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .track_focus(&self.0)
                .child(cx.new(|_| EmptyView))
        }
    }

    async fn setup(cx: &mut TestAppContext) -> (Entity<Workspace>, &mut VisualTestContext) {
        crate::tests::init_test(cx);
        let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
        let (workspace, cx) =
            cx.add_window_view(|window, cx| Workspace::test_new(project, window, cx));
        workspace.update_in(cx, |workspace, window, cx| {
            let panel = cx.new(|cx| TestPanel::new(DockPosition::Right, 0, cx));
            workspace.add_panel(panel, window, cx);
        });
        (workspace, cx)
    }

    fn open_item(workspace: &Entity<Workspace>, cx: &mut VisualTestContext) {
        workspace.update_in(cx, |workspace, window, cx| {
            let item = cx.new(|cx| {
                TestItem::new(cx).with_project_items(&[TestProjectItem::new(1, "1.txt", cx)])
            });
            workspace.add_item_to_active_pane(Box::new(item), None, true, window, cx);
        });
        cx.run_until_parked();
    }

    #[gpui::test]
    async fn test_chat_and_editor_take_turns(cx: &mut TestAppContext) {
        let (workspace, cx) = setup(cx).await;
        workspace.update(cx, |workspace, cx| {
            workspace.enable_full_area::<TestPanel>(cx)
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.focus_panel::<TestPanel>(window, cx);
        });
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));
        let chat = cx.debug_bounds("full-area-chat").unwrap();
        assert_eq!(
            chat.size.width,
            cx.update(|window, _| window.viewport_size().width)
        );

        open_item(&workspace, cx);
        assert!(!workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));
        assert!(cx.debug_bounds("full-area-chat").is_none());

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.back_to_chat(window, cx);
        });
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Right, window, cx);
        });
        cx.run_until_parked();
        assert!(!workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));
    }

    #[gpui::test]
    async fn test_unfocusing_the_chat_shows_the_editor(cx: &mut TestAppContext) {
        let (workspace, cx) = setup(cx).await;
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.enable_full_area::<TestPanel>(cx);
            workspace.focus_panel::<TestPanel>(window, cx);
        });
        cx.run_until_parked();

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_panel_focus::<TestPanel>(window, cx);
        });
        cx.run_until_parked();
        assert!(!workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));
    }

    #[gpui::test]
    async fn test_hidden_chat_opens_with_one_dock_toggle(cx: &mut TestAppContext) {
        let (workspace, cx) = setup(cx).await;
        workspace.update_in(cx, |workspace, window, cx| {
            workspace.enable_full_area::<TestPanel>(cx);
            workspace.focus_panel::<TestPanel>(window, cx);
        });
        open_item(&workspace, cx);

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.toggle_dock(DockPosition::Right, window, cx);
        });
        cx.run_until_parked();
        assert!(workspace.read_with(cx, |workspace, cx| workspace.chat_fills_area(cx)));
    }

    #[gpui::test]
    async fn test_page_covers_the_area_until_something_opens(cx: &mut TestAppContext) {
        let (workspace, cx) = setup(cx).await;
        let page = cx.new(|cx| TestPage(cx.focus_handle()));

        let shown = workspace.update_in(cx, |workspace, window, cx| {
            workspace.show_page(page.clone(), window, cx)
        });
        assert!(!shown, "pages need the full area to be enabled");

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.enable_full_area::<TestPanel>(cx);
            workspace.focus_panel::<TestPanel>(window, cx);
            assert!(workspace.show_page(page.clone(), window, cx));
        });
        cx.run_until_parked();
        assert!(cx.debug_bounds("full-area-page").is_some());
        assert!(!workspace.read_with(cx, |workspace, cx| workspace.status_bar_visible(cx)));

        workspace.update_in(cx, |workspace, window, cx| workspace.close_page(window, cx));
        cx.run_until_parked();
        workspace.read_with(cx, |workspace, cx| {
            assert!(!workspace.has_page());
            assert!(workspace.chat_fills_area(cx));
        });

        workspace.update_in(cx, |workspace, window, cx| {
            workspace.show_page(page.clone(), window, cx);
        });
        open_item(&workspace, cx);
        assert!(!workspace.read_with(cx, |workspace, _| workspace.has_page()));
    }
}
