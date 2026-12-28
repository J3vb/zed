use super::{
    CONTENT_MIN_WIDTH, SIDEBAR_WIDTH, SearchKeyLUTEntry, SettingsPageItem, SettingsUiFile,
    SettingsWindow, embedded, pages,
};
use gpui::{
    App, DEFAULT_ADDITIONAL_WINDOW_SIZE, Global, TitlebarOptions, Window, WindowBounds,
    WindowHandle, WindowOptions, point, px,
};
use project::WorktreeId;
use release_channel::ReleaseChannel;
use settings::Settings;
use ui::prelude::*;
use workspace::{MultiWorkspace, WorkspaceSettings};
use zed_actions::OpenSettingsAtTarget;

#[derive(Clone, Copy)]
pub(super) enum SettingsFileTarget {
    User,
    Project(WorktreeId),
}

impl From<&OpenSettingsAtTarget> for SettingsFileTarget {
    fn from(target: &OpenSettingsAtTarget) -> Self {
        match target {
            OpenSettingsAtTarget::User => Self::User,
            OpenSettingsAtTarget::Project { worktree_id } => {
                Self::Project(WorktreeId::from_usize(*worktree_id))
            }
        }
    }
}

pub fn open_settings_editor(
    path: Option<&str>,
    target_worktree_id: Option<WorktreeId>,
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &mut App,
) {
    open_settings_editor_at_target(
        path,
        target_worktree_id.map(SettingsFileTarget::Project),
        workspace_handle,
        cx,
    );
}

fn select_settings_file_target(
    target_file: SettingsFileTarget,
    settings_window: &mut SettingsWindow,
    window: &mut Window,
    cx: &mut Context<SettingsWindow>,
) {
    let file_index = settings_window
        .files
        .iter()
        .position(|(file, _)| match target_file {
            SettingsFileTarget::User => matches!(file, SettingsUiFile::User),
            SettingsFileTarget::Project(worktree_id) => file.worktree_id() == Some(worktree_id),
        });
    if let Some(file_index) = file_index {
        settings_window.change_file(file_index, window, cx);
    }
}

pub(super) fn open_settings_editor_to_page(
    page: &str,
    target_file: Option<SettingsFileTarget>,
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &mut App,
) {
    let page = page.to_string();
    open_settings_editor_with(workspace_handle, cx, move |settings_window, window, cx| {
        if let Some(target_file) = target_file {
            select_settings_file_target(target_file, settings_window, window, cx);
        }

        settings_window.opening_link = false;
        settings_window.search_bar.update(cx, |editor, cx| {
            editor.set_text(String::new(), window, cx);
        });
        for page_filter in &mut settings_window.filter_table {
            page_filter.fill(true);
        }
        settings_window.has_query = false;
        settings_window.filter_matches_to_file();

        let Some(navbar_entry_index) = settings_window
            .navbar_entries
            .iter()
            .position(|entry| entry.is_root && entry.title.eq_ignore_ascii_case(&page))
        else {
            log::error!("settings page not found: {page}");
            return;
        };

        settings_window.open_and_scroll_to_navbar_entry(
            navbar_entry_index,
            None,
            false,
            window,
            cx,
        );
    });
}

pub(super) fn open_settings_editor_at_target(
    path: Option<&str>,
    target_file: Option<SettingsFileTarget>,
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &mut App,
) {
    /// Assumes a settings GUI window is already open
    fn open_path(
        path: &str,
        settings_window: &mut SettingsWindow,
        window: &mut Window,
        cx: &mut Context<SettingsWindow>,
    ) {
        if path.starts_with("languages.$(language)") {
            log::error!("language-specific settings links are not currently supported");
            return;
        }

        let query = format!("#{path}");
        let indices = settings_window.filter_by_json_path(&query);

        settings_window.opening_link = true;
        settings_window.search_bar.update(cx, |editor, cx| {
            editor.set_text(query.clone(), window, cx);
        });
        settings_window.apply_match_indices(indices.iter().copied(), &query);

        if indices.len() == 1
            && let Some(search_index) = settings_window.search_index.as_ref()
        {
            let SearchKeyLUTEntry {
                page_index,
                item_index,
                header_index,
                ..
            } = search_index.key_lut[indices[0]];
            let page = &settings_window.pages[page_index];
            let item = &page.items[item_index];

            if settings_window.filter_table[page_index][item_index]
                && let SettingsPageItem::SubPageLink(link) = item
                && let SettingsPageItem::SectionHeader(header) = page.items[header_index]
            {
                settings_window.push_sub_page(link.clone(), SharedString::from(header), window, cx);
            }
        }

        cx.notify();
    }

    let path = path.map(ToOwned::to_owned);
    open_settings_editor_with(workspace_handle, cx, move |settings_window, window, cx| {
        if let Some(target_file) = target_file {
            select_settings_file_target(target_file, settings_window, window, cx);
        }
        if let Some(path) = path {
            open_path(&path, settings_window, window, cx);
        } else if target_file.is_some() {
            cx.notify();
        }
    });
}

pub fn open_skill_creator(
    open_mode: pages::SkillCreatorOpenMode,
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &mut App,
) {
    open_settings_editor_with(workspace_handle, cx, |settings_window, window, cx| {
        settings_window.navigate_to_skill_creator(open_mode, window, cx);
    });
}

type SettingsOpenRequest = (
    Option<WindowHandle<MultiWorkspace>>,
    Box<dyn FnOnce(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>)>,
);

#[derive(Default)]
struct PendingSettingsOpen {
    requests: Vec<SettingsOpenRequest>,
}

impl Global for PendingSettingsOpen {}

fn open_settings_editor_with(
    workspace_handle: Option<WindowHandle<MultiWorkspace>>,
    cx: &mut App,
    callback: impl FnOnce(&mut SettingsWindow, &mut Window, &mut Context<SettingsWindow>) + 'static,
) {
    telemetry::event!("Settings Viewed");

    if let Some(window_handle) = embedded::window_to_embed_in(workspace_handle, cx) {
        embedded::open(window_handle, cx, callback);
        return;
    }

    if cx.has_global::<PendingSettingsOpen>() {
        cx.global_mut::<PendingSettingsOpen>()
            .requests
            .push((workspace_handle, Box::new(callback)));
        return;
    }

    let existing_window = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<SettingsWindow>());

    if let Some(existing_window) = existing_window {
        existing_window
            .update(cx, |settings_window, window, cx| {
                settings_window.original_window = workspace_handle;

                window.activate_window();
                callback(settings_window, window, cx);
            })
            .ok();
        return;
    }

    cx.set_global(PendingSettingsOpen::default());

    // We have to defer this to get the workspace off the stack.
    cx.defer(move |cx| {
        let current_rem_size: f32 = theme_settings::ThemeSettings::get_global(cx)
            .ui_font_size(cx)
            .into();

        let default_bounds = DEFAULT_ADDITIONAL_WINDOW_SIZE;
        let default_rem_size = 16.0;
        let scale_factor = current_rem_size / default_rem_size;
        let scaled_bounds: gpui::Size<Pixels> = default_bounds.map(|axis| axis * scale_factor);
        let display_id = cx.active_display().map(|display| display.id());

        let app_id = ReleaseChannel::global(cx).app_id();
        let window_decorations = match std::env::var("ZED_WINDOW_DECORATIONS") {
            Ok(val) if val == "server" => gpui::WindowDecorations::Server,
            Ok(val) if val == "client" => gpui::WindowDecorations::Client,
            _ => match WorkspaceSettings::get_global(cx).window_decorations {
                settings::WindowDecorations::Server => gpui::WindowDecorations::Server,
                settings::WindowDecorations::Client => gpui::WindowDecorations::Client,
            },
        };

        let open_window = cx.open_window(
            WindowOptions {
                titlebar: Some(TitlebarOptions {
                    title: Some("Zed — Settings".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.0), px(12.0))),
                }),
                focus: true,
                show: true,
                is_movable: true,
                kind: gpui::WindowKind::Normal,
                window_background: cx.theme().window_background_appearance(),
                app_id: Some(app_id.to_owned()),
                window_decorations: Some(window_decorations),
                window_min_size: Some(gpui::Size {
                    // Do not make the settings window thinner than this,
                    // otherwise, the space used to display the actual content
                    // gets so small that certain sections grow too tall due
                    // to intense text wrapping.
                    width: SIDEBAR_WIDTH + CONTENT_MIN_WIDTH,
                    height: px(240.0),
                }),
                window_bounds: Some(WindowBounds::centered(display_id, scaled_bounds, cx)),
                display_id,
                ..Default::default()
            },
            move |window, cx| {
                let settings_window =
                    cx.new(|cx| SettingsWindow::new(workspace_handle, window, cx));
                settings_window.update(cx, |settings_window, cx| {
                    callback(settings_window, window, cx);
                });

                settings_window
            },
        );
        cx.spawn(async move |cx| {
            let result = async {
                let settings_window = open_window.await?;
                loop {
                    let requests = cx.update(|cx| {
                        std::mem::take(&mut cx.global_mut::<PendingSettingsOpen>().requests)
                    });
                    if requests.is_empty() {
                        break;
                    }
                    for (workspace_handle, callback) in requests {
                        settings_window.update(cx, |settings_window, window, cx| {
                            settings_window.original_window = workspace_handle;
                            window.activate_window();
                            callback(settings_window, window, cx);
                        })?;
                    }
                }
                anyhow::Ok(())
            }
            .await;
            cx.update(|cx| {
                cx.remove_global::<PendingSettingsOpen>();
            });
            result
        })
        .detach_and_log_err(cx);
    });
}
