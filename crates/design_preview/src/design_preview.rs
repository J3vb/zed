//! Screens for features that do not work yet, with sample data, so they can be
//! judged in the real app before anything is built. Nothing here does anything.
//! Only on when `ZED_DESIGN_PREVIEW` holds the path of a file with a [`Preview`].

mod chat;
mod dialogs;
mod my_pcs;
mod names;
mod orchestrator;
mod page;
mod parts;
mod scheduled_tasks;
mod second_brain;
mod voice;

use std::{path::PathBuf, time::Duration};

use gpui::{App, Global, SharedString, Window};
use serde::Deserialize;
use ui::prelude::*;
use util::ResultExt as _;
use workspace::{MultiWorkspace, Workspace};

pub use chat::{
    chat_banner, chat_step, is_unknown_thread, model_note, project_badge, runs_on_selector,
    thread_line, title_bar_button,
};
pub use my_pcs::{SETTINGS_PATH, VOICE_SETTINGS_PATH, settings_page, voice_settings_page};
pub use orchestrator::{COORDINATOR_SETTINGS_PATH, coordinator_settings_page};
pub use page::{left_menu_items, project_threads};
pub use scheduled_tasks::read_only_button;
pub use second_brain::{
    note_group, note_line, note_subtitle, second_brain_banner, second_brain_note,
    second_brain_page, second_brain_status,
};
pub use voice::{no_model_button, thread_icon, voice_buttons, voice_strip};

const POLL_INTERVAL: Duration = Duration::from_millis(200);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pc {
    Laptop,
    #[default]
    Desktop,
}

impl Pc {
    pub(crate) fn other(self) -> Self {
        match self {
            Self::Laptop => Self::Desktop,
            Self::Desktop => Self::Laptop,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Laptop => "Laptop",
            Self::Desktop => "Desktop",
        }
    }

    pub(crate) fn lowercase(self) -> &'static str {
        match self {
            Self::Laptop => "laptop",
            Self::Desktop => "desktop",
        }
    }

    pub(crate) fn device_name(self) -> &'static str {
        match self {
            Self::Laptop => names::LAPTOP,
            Self::Desktop => names::DESKTOP,
        }
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Laptop => IconName::Laptop,
            Self::Desktop => IconName::Screen,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Connection {
    #[default]
    Connected,
    Off,
    NotFound,
    NotSetUp,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Preview {
    pub pc: Pc,
    pub connection: Connection,
    /// Opened when it changes: `settings`, `second_brain` or `chat`.
    pub open: String,
    pub dialog: String,
    pub settings: String,
    pub second_brain: String,
    pub chat: String,
    pub voice: String,
    /// A whole page of its own. `none` only shows the new items in the left menu.
    pub page: String,
}

struct GlobalPreview(Preview);

impl Global for GlobalPreview {}

pub fn preview(cx: &App) -> Option<&Preview> {
    cx.try_global::<GlobalPreview>().map(|global| &global.0)
}

pub fn init(cx: &mut App) {
    let Some(path) = std::env::var_os("ZED_DESIGN_PREVIEW").map(PathBuf::from) else {
        return;
    };
    cx.set_global(GlobalPreview(Preview::default()));
    cx.spawn(async move |cx| {
        let mut last_text = String::new();
        loop {
            let text = cx
                .background_spawn({
                    let path = path.clone();
                    async move { std::fs::read_to_string(path) }
                })
                .await
                .log_err()
                .unwrap_or_default();
            if !text.is_empty() && text != last_text {
                match serde_json::from_str::<Preview>(&text) {
                    Ok(preview) => cx.update(|cx| show(preview, cx)),
                    Err(error) => log::error!("design preview: {error}"),
                }
                last_text = text;
            }
            cx.background_executor().timer(POLL_INTERVAL).await;
        }
    })
    .detach();
}

fn show(preview: Preview, cx: &mut App) {
    let previous = std::mem::replace(&mut cx.global_mut::<GlobalPreview>().0, preview.clone());
    cx.refresh_windows();
    let Some(window) = cx
        .active_window()
        .into_iter()
        .chain(cx.windows())
        .find_map(|window| window.downcast::<MultiWorkspace>())
    else {
        return;
    };
    window
        .update(cx, |multi_workspace, window, cx| {
            let workspace = multi_workspace.workspace().clone();
            workspace.update(cx, |workspace, cx| {
                dialogs::close(workspace, window, cx);
                if preview.open != previous.open {
                    open_place(&preview.open, workspace, window, cx);
                }
                if preview.page != previous.page {
                    page::show(&preview.page, workspace, window, cx);
                }
                if !preview.dialog.is_empty() {
                    let name = SharedString::from(preview.dialog.clone());
                    cx.defer_in(window, move |workspace, window, cx| {
                        dialogs::open(name, workspace, window, cx);
                    });
                }
            });
        })
        .log_err();
}

fn open_place(
    place: &str,
    workspace: &mut Workspace,
    window: &mut Window,
    cx: &mut Context<Workspace>,
) {
    match place {
        "settings" => {
            let action = zed_actions::OpenSettingsAt {
                path: SETTINGS_PATH.to_string(),
                target: None,
            };
            window.dispatch_action(Box::new(action), cx);
        }
        "second_brain" => match cx.build_action("second_brain::OpenSecondBrain", None) {
            Ok(action) => window.dispatch_action(action, cx),
            Err(error) => log::error!("design preview: {error}"),
        },
        "chat" => workspace.close_page(window, cx),
        _ => {}
    }
}

pub(crate) fn text_or(condition: bool, yes: &'static str, no: &'static str) -> SharedString {
    if condition { yes } else { no }.into()
}
