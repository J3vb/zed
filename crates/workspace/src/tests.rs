mod active_item;
mod autosave;
mod centered_layout;
mod close_items;
mod close_window;
mod disk_deletion;
mod flexible_panels;
mod hot_exit;
mod join_panes;
mod managed_resources;
mod move_items;
mod multi_buffer;
mod navigation;
mod pane_navigation;
mod panel_focus;
mod panel_size;
mod panels;
mod persisted_paths;
mod picker;
mod recent_paths;
mod resource_approvals;
mod restore_docks;
mod restore_tabs;
mod save_prompt;
mod status_and_theme;
mod title_templates;
mod toggle_docks;
mod window_title;
mod workspace_switch;
mod zoom;
use std::{cell::RefCell, rc::Rc, sync::Arc, time::Duration};

use super::*;
use crate::{
    dock::{PanelEvent, test::TestPanel},
    invalid_item_view::InvalidItemView,
    item::{
        ItemBufferKind, ItemEvent,
        test::{TestItem, TestProjectItem},
    },
    persistence::model::DockData,
};
use fs::{FakeFs, RemoveOptions};
use gpui::{
    DismissEvent, Empty, EventEmitter, FocusHandle, Focusable, Modifiers, Render, TestAppContext,
    UpdateGlobal, VisualTestContext, px,
};
use project::{Project, ProjectEntryId, WorktreeId};
use serde_json::json;
use settings::{SettingsStore, SplicingVec};
use util::path;
use util::rel_path::rel_path;

fn add_an_item_to_active_pane(
    cx: &mut VisualTestContext,
    workspace: &Entity<Workspace>,
    item_id: u64,
) -> Entity<TestItem> {
    let item = cx.new(|cx| {
        TestItem::new(cx).with_project_items(&[TestProjectItem::new(
            item_id,
            "item{item_id}.txt",
            cx,
        )])
    });
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.add_item_to_active_pane(Box::new(item.clone()), None, false, window, cx);
    });
    item
}

fn split_pane(cx: &mut VisualTestContext, workspace: &Entity<Workspace>) -> Entity<Pane> {
    workspace.update_in(cx, |workspace, window, cx| {
        workspace.split_pane(
            workspace.active_pane().clone(),
            SplitDirection::Right,
            window,
            cx,
        )
    })
}

fn render_center_group(
    workspace: &Workspace,
    window: &mut Window,
    cx: &mut App,
) -> pane_group::PaneRenderResult {
    workspace.center.root.render(
        0,
        None,
        None,
        &PaneRenderContext {
            follower_states: &workspace.follower_states,
            active_call: workspace.active_call(),
            active_pane: &workspace.active_pane,
            app_state: &workspace.app_state,
            project: &workspace.project,
            workspace: &workspace.weak_self,
        },
        window,
        cx,
    )
}

struct TestModal(FocusHandle);

impl TestModal {
    fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        Self(cx.focus_handle())
    }
}

impl EventEmitter<DismissEvent> for TestModal {}

impl Focusable for TestModal {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.0.clone()
    }
}

impl ModalView for TestModal {}

impl Render for TestModal {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<TestModal>) -> impl IntoElement {
        div().track_focus(&self.0)
    }
}

mod register_project_item_tests;

fn pane_items_paths(pane: &Entity<Pane>, cx: &App) -> Vec<String> {
    pane.read(cx)
        .items()
        .flat_map(|item| {
            item.project_paths(cx)
                .into_iter()
                .map(|path| path.path.display(PathStyle::local()).into_owned())
        })
        .collect()
}

pub fn init_test(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let settings_store = SettingsStore::test(cx);
        cx.set_global(settings_store);
        cx.set_global(db::AppDatabase::test_new());
        theme_settings::init(theme::LoadThemes::JustBase, cx);
    });
}

fn dirty_project_item(id: u64, path: &str, cx: &mut App) -> Entity<TestProjectItem> {
    let item = TestProjectItem::new(id, path, cx);
    item.update(cx, |item, _| {
        item.is_dirty = true;
    });
    item
}

fn new_test_project_item(
    id: u64,
    path: &str,
    worktree_id: WorktreeId,
    cx: &mut App,
) -> Entity<TestProjectItem> {
    let item = TestProjectItem::new(id, path, cx);
    item.update(cx, |item, _| {
        if let Some(ref mut project_path) = item.project_path {
            project_path.worktree_id = worktree_id;
        }
    });
    item
}

#[gpui::test]
async fn test_panel_buttons_work_while_dock_is_zoomed(cx: &mut gpui::TestAppContext) {
    init_test(cx);
    let fs = FakeFs::new(cx.executor());
    let project = Project::test(fs, [], cx).await;
    // Workspace actions are registered on the `MultiWorkspace` root, so a bare `Workspace`
    // window wouldn't route dispatched actions to the workspace.
    let (multi_workspace, cx) =
        cx.add_window_view(|window, cx| MultiWorkspace::test_new(project, window, cx));
    let workspace =
        multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());

    let (zoomed_panel, sibling_panel) = workspace.update_in(cx, |workspace, window, cx| {
        workspace.register_action(|workspace, _: &ToggleSecondTestPanel, window, cx| {
            workspace.toggle_panel_focus::<SecondTestPanel>(window, cx);
        });
        let sibling_panel = cx.new(|cx| SecondTestPanel {
            focus_handle: cx.focus_handle(),
            zoomed: false,
        });
        workspace.add_panel(sibling_panel.clone(), window, cx);
        let zoomed_panel = cx.new(|cx| TestPanel::new(DockPosition::Bottom, 100, cx));
        workspace.add_panel(zoomed_panel.clone(), window, cx);
        workspace.toggle_panel_focus::<TestPanel>(window, cx);
        (zoomed_panel, sibling_panel)
    });
    zoomed_panel.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.zoomed_position, Some(DockPosition::Bottom));
    });

    let sibling_button = cx
        .debug_bounds("ICON-Terminal")
        .expect("sibling panel button should be rendered in the status bar");
    cx.simulate_click(sibling_button.center(), Modifiers::none());
    cx.run_until_parked();
    workspace.update_in(cx, |workspace, window, cx| {
        let dock = workspace.bottom_dock().read(cx);
        assert!(dock.is_open());
        assert_eq!(
            dock.active_panel().map(|panel| panel.panel_id()),
            Some(sibling_panel.entity_id()),
        );
        assert!(
            sibling_panel
                .read(cx)
                .focus_handle(cx)
                .contains_focused(window, cx)
        );
    });

    sibling_panel.update(cx, |_, cx| cx.emit(PanelEvent::ZoomIn));
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, _| {
        assert_eq!(workspace.zoomed_position, Some(DockPosition::Bottom));
    });

    let close_button = cx
        .debug_bounds("ICON-Terminal")
        .expect("active panel button should be rendered in the status bar");
    cx.simulate_click(close_button.center(), Modifiers::none());
    cx.run_until_parked();
    workspace.read_with(cx, |workspace, cx| {
        assert!(!workspace.bottom_dock().read(cx).is_open());
        assert_eq!(workspace.zoomed_position, None);
    });
}

actions!(test_only, [ToggleSecondTestPanel]);

struct SecondTestPanel {
    focus_handle: FocusHandle,
    zoomed: bool,
}

impl EventEmitter<PanelEvent> for SecondTestPanel {}

impl Focusable for SecondTestPanel {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SecondTestPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("second-test-panel")
            .track_focus(&self.focus_handle(cx))
    }
}

impl Panel for SecondTestPanel {
    fn persistent_name() -> &'static str {
        "SecondTestPanel"
    }

    fn panel_key() -> &'static str {
        "SecondTestPanel"
    }

    fn position(&self, _: &Window, _: &App) -> DockPosition {
        DockPosition::Bottom
    }

    fn position_is_valid(&self, _: DockPosition) -> bool {
        true
    }

    fn set_position(&mut self, _: DockPosition, _: &mut Window, _: &mut Context<Self>) {}

    fn default_size(&self, _: &Window, _: &App) -> Pixels {
        px(300.)
    }

    fn icon(&self, _: &Window, _: &App) -> Option<ui::IconName> {
        Some(ui::IconName::Terminal)
    }

    fn icon_tooltip(&self, _: &Window, _: &App) -> Option<&'static str> {
        Some("Second Test Panel")
    }

    fn toggle_action(&self) -> Box<dyn Action> {
        ToggleSecondTestPanel.boxed_clone()
    }

    fn activation_priority(&self) -> u32 {
        200
    }

    fn is_zoomed(&self, _: &Window, _: &App) -> bool {
        self.zoomed
    }

    fn set_zoomed(&mut self, zoomed: bool, _: &mut Window, _: &mut Context<Self>) {
        self.zoomed = zoomed;
    }
}
