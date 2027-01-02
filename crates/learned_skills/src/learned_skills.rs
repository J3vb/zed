//! Skills that Zed makes and improves by itself.
//!
//! When a chat is done, a local model looks back at it. Work that comes back
//! becomes a skill, and a correction makes a skill better. The person sees each
//! change in the chat and can undo it.

mod agent_link;
mod chat;
mod chat_note;
mod edit_skill;
mod learn;
mod models;
mod page;
mod skills;
mod store;
#[cfg(test)]
mod tests;
mod texts;

use std::rc::Rc;

use acp_thread::AcpThread;
use agent_skills::LearnedSkills;
use gpui::{App, AppContext as _, Entity, Global};
use pc_link::PcLink;

pub use page::SkillsPage;
use skills::Skills;

struct GlobalSkills(Entity<Skills>);

impl Global for GlobalSkills {}

pub fn init(cx: &mut App) {
    let fs = <dyn fs::Fs>::global(cx);
    let skills = cx.new(|cx| Skills::new(PcLink::global(cx), fs, cx));
    cx.set_global(GlobalSkills(skills.clone()));
    agent_ui::add_chat_end_note(chat_note::end_note, cx);
    cx.set_global(LearnedSkills(Rc::new({
        let skills = skills.downgrade();
        move |paths, cx| {
            let folders = skills::describe(paths, cx);
            let skills = skills.clone();
            cx.spawn(async move |cx| {
                let folders = folders.await;
                skills
                    .update(cx, |skills, _| skills.for_folders(&folders))
                    .unwrap_or_default()
            })
        }
    })));
    let skills = skills.downgrade();
    cx.observe_new(move |_: &mut AcpThread, _, cx| {
        let chat = cx.entity();
        skills
            .update(cx, |skills, cx| skills.follow(&chat, cx))
            .ok();
    })
    .detach();
}

fn skills(cx: &App) -> Option<Entity<Skills>> {
    cx.try_global::<GlobalSkills>()
        .map(|global| global.0.clone())
}
