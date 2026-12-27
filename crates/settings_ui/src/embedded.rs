//! Shows the settings as a page inside a workspace window, instead of in a
//! window of their own.

use std::collections::HashMap;

use gpui::{
    AnyElement, App, Context, Div, Entity, Focusable, Global, Window, WindowHandle, WindowId,
    prelude::*,
};
use util::ResultExt as _;
use workspace::{MultiWorkspace, client_side_decorations};

use crate::SettingsWindow;

#[derive(Default)]
struct EmbeddedSettings {
    settings_by_window: HashMap<WindowId, Entity<SettingsWindow>>,
}

impl Global for EmbeddedSettings {}

/// Opens the settings inside the workspace window from now on.
pub fn embed_in_workspace(cx: &mut App) {
    cx.set_global(EmbeddedSettings::default());
}

pub(crate) fn window_to_embed_in(
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &App,
) -> Option<WindowHandle<MultiWorkspace>> {
    cx.try_global::<EmbeddedSettings>()?;
    workspace_handle
        .or_else(|| cx.active_window()?.downcast::<MultiWorkspace>())
        .or_else(|| {
            cx.windows()
                .into_iter()
                .find_map(|window| window.downcast::<MultiWorkspace>())
        })
}

pub(crate) fn open(
    window_handle: WindowHandle<MultiWorkspace>,
    cx: &mut App,
    callback: impl FnOnce(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) + 'static,
) {
    cx.defer(move |cx| {
        cx.update_window(window_handle.into(), |root, window, cx| {
            let Ok(multi_workspace) = root.downcast::<MultiWorkspace>() else {
                return;
            };
            window.activate_window();

            let settings = settings_for_window(window, cx).unwrap_or_else(|| {
                let settings = cx.new(|cx| SettingsWindow::new(Some(window_handle), window, cx));
                settings.update(cx, |settings, _| {
                    settings.title_bar = None;
                    settings.embedded_in = Some(multi_workspace.downgrade());
                });
                remember_settings(window, settings.clone(), cx);
                let window_id = window.window_handle().window_id();
                cx.observe_release(&multi_workspace, move |_, cx| {
                    if cx.has_global::<EmbeddedSettings>() {
                        cx.global_mut::<EmbeddedSettings>()
                            .settings_by_window
                            .remove(&window_id);
                    }
                })
                .detach();
                settings
            });

            let workspace = multi_workspace.read(cx).workspace().clone();
            workspace.update(cx, |workspace, cx| {
                workspace.show_page(settings.clone(), window, cx)
            });
            settings.update(cx, |settings, cx| {
                settings.search_bar.focus_handle(cx).focus(window, cx);
                callback(settings, window, cx);
            });
        })
        .log_err();
    });
}

pub(crate) fn settings_for_window(window: &Window, cx: &App) -> Option<Entity<SettingsWindow>> {
    cx.try_global::<EmbeddedSettings>()?
        .settings_by_window
        .get(&window.window_handle().window_id())
        .cloned()
}

fn remember_settings(window: &Window, settings: Entity<SettingsWindow>, cx: &mut App) {
    let open_windows = cx
        .windows()
        .into_iter()
        .map(|window| window.window_id())
        .collect::<Vec<_>>();
    let window_id = window.window_handle().window_id();
    let settings_by_window = &mut cx.global_mut::<EmbeddedSettings>().settings_by_window;
    settings_by_window.retain(|window_id, _| open_windows.contains(window_id));
    settings_by_window.insert(window_id, settings);
}

pub(crate) fn decorate(
    embedded: bool,
    content: Div,
    window: &mut Window,
    cx: &mut App,
) -> AnyElement {
    if embedded {
        content.into_any_element()
    } else {
        client_side_decorations(content, window, cx).into_any_element()
    }
}

impl SettingsWindow {
    pub(crate) fn close(&self, window: &mut Window, cx: &mut App) {
        let Some(multi_workspace) = &self.embedded_in else {
            window.remove_window();
            return;
        };
        if let Some(multi_workspace) = multi_workspace.upgrade() {
            let workspace = multi_workspace.read(cx).workspace().clone();
            workspace.update(cx, |workspace, cx| workspace.close_page(window, cx));
        }
    }
}

#[cfg(test)]
mod tests {
    use fs::FakeFs;
    use gpui::TestAppContext;
    use project::Project;
    use workspace::{AppState, dock::test::TestPanel};

    use super::*;

    #[gpui::test]
    async fn test_settings_open_as_a_page(cx: &mut TestAppContext) {
        let app_state = cx.update(|cx| {
            crate::test::register_settings(cx);
            release_channel::init("0.0.0".parse().unwrap(), cx);
            crate::init(cx);
            embed_in_workspace(cx);
            let app_state = AppState::test(cx);
            AppState::set_global(app_state.clone(), cx);
            app_state
        });
        let project = Project::test(FakeFs::new(cx.executor()), [], cx).await;
        let (multi_workspace, cx) = cx.add_window_view(|window, cx| {
            let workspace = cx.new(|cx| {
                workspace::Workspace::new(
                    Default::default(),
                    project.clone(),
                    app_state,
                    window,
                    cx,
                )
            });
            workspace.update(cx, |workspace, cx| {
                workspace.enable_full_area::<TestPanel>(cx)
            });
            MultiWorkspace::new(workspace, window, cx)
        });
        cx.run_until_parked();

        cx.dispatch_action(zed_actions::OpenSettings);
        cx.run_until_parked();

        let workspace =
            multi_workspace.read_with(cx, |multi_workspace, _| multi_workspace.workspace().clone());
        let settings = workspace
            .read_with(cx, |workspace, _| workspace.page::<SettingsWindow>())
            .expect("settings should be shown as a page");
        cx.update(|window, cx| {
            assert_eq!(cx.windows().len(), 1);
            let settings = settings.read(cx);
            assert!(settings.search_bar.focus_handle(cx).is_focused(window));
            assert_eq!(settings.active_project(cx), Some(project.clone()));
        });

        settings.update_in(cx, |settings, window, cx| settings.close(window, cx));
        cx.run_until_parked();
        assert!(!workspace.read_with(cx, |workspace, _| workspace.has_page()));
        assert_eq!(cx.update(|_, cx| cx.windows().len()), 1);
    }
}
