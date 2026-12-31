//! Skills that Zed makes and improves by itself.
//!
//! Only the screens so far. They show the file in `ZED_SKILLS_SAMPLE`, and
//! without that nothing of this is visible.

mod chat_note;
mod page;
mod store;

use std::path::PathBuf;

use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, Entity, Global};
use util::ResultExt as _;

pub use page::SkillsPage;
use store::Skills;

struct GlobalSkills(Entity<Skills>);

impl Global for GlobalSkills {}

pub fn init(cx: &mut App) {
    let Some(path) = std::env::var_os("ZED_SKILLS_SAMPLE").map(PathBuf::from) else {
        return;
    };
    let Some(skills) = load(&path).log_err() else {
        return;
    };
    let skills = cx.new(|_| skills);
    cx.set_global(GlobalSkills(skills));
    agent_ui::set_chat_end_note(chat_note::end_note, cx);
}

fn load(path: &PathBuf) -> Result<Skills> {
    let text = std::fs::read_to_string(path).context("reading the sample skills")?;
    serde_json::from_str(&text).context("parsing the sample skills")
}

pub fn is_available(cx: &App) -> bool {
    cx.has_global::<GlobalSkills>()
}

fn skills(cx: &App) -> Option<Entity<Skills>> {
    cx.try_global::<GlobalSkills>()
        .map(|global| global.0.clone())
}
