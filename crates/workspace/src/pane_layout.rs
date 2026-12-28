use super::{
    Dock, DockPosition, Event, Pane, PaneRenderContext, SplitDirection, ToggleCenteredLayout,
    ToggleEditorZoom, Workspace, WorkspaceDb, WorkspaceSettings, leader_border_for_pane, ui,
};
use gpui::{
    App, AppContext, Axis, Bounds, Context, Entity, Focusable, Stateful, TaskExt, relative,
};
use settings::{CenteredPaddingSettings, Settings};
use ui::Window;
use ui::prelude::*;

impl Workspace {
    pub fn bounding_box_for_pane(&self, pane: &Entity<Pane>) -> Option<Bounds<Pixels>> {
        self.center.bounding_box_for_pane(pane)
    }

    pub fn find_pane_in_direction(
        &mut self,
        direction: SplitDirection,
        cx: &App,
    ) -> Option<Entity<Pane>> {
        self.center
            .find_pane_in_direction(&self.active_pane, direction, cx)
            .cloned()
    }

    pub fn swap_pane_in_direction(&mut self, direction: SplitDirection, cx: &mut Context<Self>) {
        if let Some(to) = self.find_pane_in_direction(direction, cx) {
            self.center.swap(&self.active_pane, &to);
            cx.notify();
        }
    }

    pub fn move_pane_to_border(&mut self, direction: SplitDirection, cx: &mut Context<Self>) {
        if self
            .center
            .move_to_border(&self.active_pane, direction)
            .unwrap()
        {
            cx.notify();
        }
    }

    pub fn resize_pane(
        &mut self,
        axis: gpui::Axis,
        amount: Pixels,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let docks = self.all_docks();
        let active_dock = docks
            .into_iter()
            .find(|dock| dock.focus_handle(cx).contains_focused(window, cx));

        if let Some(dock_entity) = active_dock {
            let dock = dock_entity.read(cx);
            let Some(panel_size) = self.dock_size(&dock, window, cx) else {
                return;
            };
            match dock.position() {
                DockPosition::Left => self.resize_left_dock(panel_size + amount, window, cx),
                DockPosition::Bottom => self.resize_bottom_dock(panel_size + amount, window, cx),
                DockPosition::Right => self.resize_right_dock(panel_size + amount, window, cx),
            }
        } else {
            self.center
                .resize(&self.active_pane, axis, amount, &self.bounds);
        }
        cx.notify();
    }

    pub fn reset_pane_sizes(&mut self, cx: &mut Context<Self>) {
        self.center.reset_pane_sizes();
        cx.notify();
    }

    pub(super) fn render_notifications(
        &self,
        _window: &mut Window,
        _cx: &mut Context<Self>,
    ) -> Option<Div> {
        if self.notifications.is_empty() {
            None
        } else {
            Some(
                div()
                    .absolute()
                    .right_3()
                    .bottom_3()
                    .w_112()
                    .h_full()
                    .flex()
                    .flex_col()
                    .justify_end()
                    .gap_2()
                    .children(
                        self.notifications
                            .iter()
                            .map(|(_, notification)| notification.clone().into_any_element()),
                    ),
            )
        }
    }

    pub fn toggle_centered_layout(
        &mut self,
        _: &ToggleCenteredLayout,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.centered_layout = !self.centered_layout;
        if let Some(database_id) = self.database_id() {
            let db = WorkspaceDb::global(cx);
            let centered_layout = self.centered_layout;
            cx.background_spawn(async move {
                db.set_centered_layout(database_id, centered_layout).await
            })
            .detach_and_log_err(cx);
        }
        cx.notify();
    }

    pub fn toggle_editor_zoom(
        &mut self,
        _: &ToggleEditorZoom,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.zoomed.is_some() {
            self.active_pane.update(cx, |pane, cx| {
                pane.set_zoomed(false, cx);
            });
            self.zoomed = None;
            self.zoomed_position = None;
            cx.emit(Event::ZoomChanged);
        }

        if let Some(maximized) = self.maximized_pane.take() {
            if maximized.upgrade().as_ref() == Some(&self.active_pane) {
                cx.notify();
                return;
            }
        }

        self.maximized_pane = Some(self.active_pane.downgrade());
        window.focus(&self.active_pane.focus_handle(cx), cx);
        cx.notify();
    }

    pub fn is_pane_maximized(&self) -> bool {
        self.maximized_pane.is_some()
    }

    fn adjust_padding(padding: Option<f32>) -> f32 {
        padding
            .unwrap_or(CenteredPaddingSettings::default().0)
            .clamp(
                CenteredPaddingSettings::MIN_PADDING,
                CenteredPaddingSettings::MAX_PADDING,
            )
    }

    pub(super) fn render_dock(
        &self,
        position: DockPosition,
        dock: &Entity<Dock>,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Stateful<Div>> {
        if self.zoomed_position == Some(position) || self.dock_holds_chat(position, cx) {
            return None;
        }

        let leader_border = dock.read(cx).active_panel().and_then(|panel| {
            let pane = panel.pane(cx)?;
            let follower_states = &self.follower_states;
            leader_border_for_pane(follower_states, &pane, window, cx)
        });

        // Expose each open dock as a landmark region so assistive technology
        // can navigate to it, and so region navigation announces it. While a
        // screen reader is active the wrapper is also the focus target for
        // region navigation (it carries the landmark role and label), so
        // focusing it announces the region instead of falling back to the whole
        // window. We only make it focusable in that case so it never adds a
        // hitbox or intercepts mouse focus for other users.
        let (dock_element_id, dock_label) = match position {
            DockPosition::Left => ("left-dock", "Left dock"),
            DockPosition::Right => ("right-dock", "Right dock"),
            DockPosition::Bottom => ("bottom-dock", "Bottom dock"),
        };
        let dock_is_open = dock.read(cx).is_open();
        let a11y_active = window.is_a11y_active();

        let mut container = div()
            .id(dock_element_id)
            .when(dock_is_open, |this| {
                this.role(gpui::Role::Complementary)
                    .aria_label(dock_label)
                    .when(a11y_active, |this| {
                        this.track_focus(self.region_focus_handles.dock(position))
                    })
            })
            .flex()
            .overflow_hidden()
            .flex_none()
            .child(dock.clone())
            .children(leader_border);

        // Apply sizing only when the dock is open. When closed the dock is still
        // included in the element tree so its focus handle remains mounted — without
        // this, toggle_panel_focus cannot focus the panel when the dock is closed.
        let dock = dock.read(cx);
        if let Some(panel) = dock.visible_panel() {
            let size_state = dock.stored_panel_size_state(panel.as_ref());
            let min_size = panel.min_size(window, cx);
            if position.axis() == Axis::Horizontal {
                let use_flexible = panel.has_flexible_size(window, cx);
                let flex_grow = if use_flexible {
                    size_state
                        .and_then(|state| state.flex)
                        .or_else(|| self.default_dock_flex(position))
                } else {
                    None
                };
                if let Some(grow) = flex_grow {
                    let grow = (grow / self.center_full_height_column_count()).max(0.001);
                    let style = container.style();
                    style.flex_grow = Some(grow);
                    style.flex_shrink = Some(1.0);
                    style.flex_basis = Some(relative(0.).into());
                } else {
                    let size = size_state
                        .and_then(|state| state.size)
                        .unwrap_or_else(|| panel.default_size(window, cx));
                    container = container.w(size);
                    // Allow the fixed-width dock to shrink when there isn't
                    // enough space (e.g. when the sidebar is open). The
                    // stored size is preserved so the dock expands back
                    // when space becomes available.
                    let style = container.style();
                    style.flex_shrink = Some(1.0);
                }
                if let Some(min) = min_size {
                    container = container.min_w(min);
                }
            } else {
                let size = size_state
                    .and_then(|state| state.size)
                    .unwrap_or_else(|| panel.default_size(window, cx));
                container = container.h(size);
            }
        }

        Some(container)
    }

    /// Renders the center pane group wrapped in a `Main` landmark so assistive
    /// technology recognizes the editor as the main region and can navigate to
    /// it. While a screen reader is active the wrapper is also the focus target
    /// for region navigation (it carries the landmark role and label), so
    /// focusing it announces "Editor" instead of falling back to the whole
    /// window. We only make it focusable in that case so it never adds a hitbox
    /// or intercepts mouse focus for other users.
    pub(super) fn render_center(
        &self,
        render_cx: &PaneRenderContext,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        div()
            .id("editor-region")
            .role(gpui::Role::Main)
            .aria_label("Editor")
            .when(window.is_a11y_active(), |this| {
                this.track_focus(&self.region_focus_handles.editor)
            })
            .size_full()
            .relative()
            .flex()
            .flex_col()
            .children(self.render_back_to_chat(cx))
            .child(div().flex_1().min_h_0().child(self.center.render(
                self.zoomed.as_ref(),
                self.maximized_pane.as_ref(),
                render_cx,
                window,
                cx,
            )))
            .children(self.render_full_chat(cx))
    }
}

type PanePadding = (Option<Div>, Option<Div>);

impl Workspace {
    pub(super) fn centered_layout_paddings(&self, cx: &App) -> (PanePadding, PanePadding) {
        let pad_center_pane = self.centered_layout
            && !self.chat_fills_area(cx)
            && self.center.panes().len() == 1
            && self.active_item(cx).is_some();
        let pad_zoomed_pane =
            self.centered_layout && self.zoomed.is_some() && self.zoomed_position.is_none();
        let render_padding = |size| {
            (size > 0.0).then(|| {
                div()
                    .h_full()
                    .w(relative(size))
                    .bg(cx.theme().colors().editor_background)
                    .border_color(cx.theme().colors().pane_group_border)
            })
        };
        let render_centered_paddings = |enabled: bool| {
            if !enabled {
                return (None, None);
            }

            let settings = WorkspaceSettings::get_global(cx).centered_layout;
            (
                render_padding(Self::adjust_padding(
                    settings.left_padding.map(|padding| padding.0),
                )),
                render_padding(Self::adjust_padding(
                    settings.right_padding.map(|padding| padding.0),
                )),
            )
        };
        (
            render_centered_paddings(pad_center_pane),
            render_centered_paddings(pad_zoomed_pane),
        )
    }
}
