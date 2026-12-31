//! What a chat shows after Zed learned something from it.

use acp_thread::{AcpThread, ThreadStatus};
use gpui::{AnyElement, App, Entity, prelude::*};
use my_pcs_ui::{buttons, card, main_button, note, side_button};
use ui::prelude::*;
use workspace::Workspace;

use crate::{
    page::{SkillsPage, View, title_row},
    store::Learned,
};

pub(crate) fn end_note(chat: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let chat = chat.read(cx);
    if chat.status() == ThreadStatus::Generating {
        return None;
    }
    let title = chat.title()?;
    let skills = crate::skills(cx)?;
    let (index, learned) = skills
        .read(cx)
        .learned
        .iter()
        .enumerate()
        .find(|(_, learned)| learned.chat.as_str() == title.as_ref())?;
    let model = skills.read(cx).local_model.clone();
    Some(
        div()
            .px_5()
            .py_3()
            .child(render(index, learned, model, cx))
            .into_any_element(),
    )
}

fn render(index: usize, learned: &Learned, model: String, cx: &App) -> AnyElement {
    let change = |is_undone: bool| {
        move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| {
            if let Some(skills) = crate::skills(cx) {
                skills.update(cx, |skills, cx| {
                    if let Some(learned) = skills.learned.get_mut(index) {
                        learned.is_undone = is_undone;
                    }
                    cx.notify();
                });
            }
            cx.refresh_windows();
        }
    };
    if learned.is_undone {
        let (title, explanation) = if learned.is_new_skill() {
            (
                format!("{} is removed", learned.skill),
                "Zed will not make this skill again by itself.",
            )
        } else {
            (
                format!("{} is as it was", learned.skill),
                "Zed will not make this change again by itself.",
            )
        };
        return card(cx)
            .child(title_row(IconName::Sparkle, Color::Muted, title))
            .child(Label::new(explanation))
            .child(buttons([
                side_button("put-back", "Put it back").on_click(change(false))
            ]))
            .into_any_element();
    }
    let title = if learned.is_new_skill() {
        format!("New skill: {}", learned.skill)
    } else {
        format!("Improved: {}", learned.skill)
    };
    let name = learned.skill.clone();
    card(cx)
        .child(title_row(IconName::Sparkle, Color::Accent, title))
        .child(Label::new(learned.explanation.clone()))
        .when(!learned.is_new_skill(), |this| {
            this.child(crate::page::lines(&learned.lines, cx))
        })
        .when(learned.is_new_skill(), |this| {
            this.child(note(format!("Made by {model}. No plan usage.")))
        })
        .child(buttons([
            main_button("view-skill", "View").on_click(move |_, window, cx| {
                let Some(workspace) = Workspace::for_window(window, cx) else {
                    return;
                };
                workspace.update(cx, |workspace, cx| {
                    SkillsPage::open_view(workspace, View::Skill(name.clone()), window, cx);
                });
            }),
            side_button("undo-skill", "Undo").on_click(change(true)),
        ]))
        .into_any_element()
}
