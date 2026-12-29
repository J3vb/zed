/// This repository is public, so the real names only come in while building the preview.
macro_rules! name {
    ($variable:literal, $neutral:literal) => {
        match option_env!($variable) {
            Some(name) => name,
            None => $neutral,
        }
    };
}

pub(crate) const LAPTOP: &str = name!("DESIGN_PREVIEW_LAPTOP", "MY-LAPTOP");
pub(crate) const DESKTOP: &str = name!("DESIGN_PREVIEW_DESKTOP", "MY-DESKTOP");
pub(crate) const DESKTOP_FOLDER: &str = name!("DESIGN_PREVIEW_DESKTOP_FOLDER", "D:\\Projects");
pub(crate) const CHAT_PROJECT: &str = name!("DESIGN_PREVIEW_CHAT_PROJECT", "chat-app");
pub(crate) const GAME_PROJECT: &str = name!("DESIGN_PREVIEW_GAME_PROJECT", "game-mod");
pub(crate) const APP_PROJECT: &str = name!("DESIGN_PREVIEW_APP_PROJECT", "side-project");
