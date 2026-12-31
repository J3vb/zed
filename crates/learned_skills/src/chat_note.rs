//! What a chat shows after Zed learned something from it.

use acp_thread::{AcpThread, ThreadStatus};
use gpui::{AnyElement, App, ClickEvent, Entity, prelude::*};
use my_pcs_ui::{buttons, card, main_button, note, side_button};
use ui::prelude::*;
use workspace::Workspace;

use crate::{
    chat::questions,
    page::{SkillsPage, View, title_row, waiting_line},
    store::{Learned, Store, Waiting, changed_lines},
};

pub(crate) fn end_note(chat: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let chat = chat.read(cx);
    if chat.status() == ThreadStatus::Generating {
        return None;
    }
    let skills = crate::skills(cx)?;
    let store = skills.read(cx).store();
    let session = chat.session_id().0.as_ref();
    let questions = questions(chat);
    let learned = store
        .learned_in(session)
        .filter(|learned| learned.questions == questions);
    let waiting = store
        .waiting_from(session)
        .filter(|waiting| waiting.questions == questions);
    let note = match (learned, waiting) {
        (_, Some(waiting)) => render_waiting(waiting, cx),
        (Some(learned), None) => render_learned(learned, store, cx)?,
        (None, None) => return None,
    };
    Some(div().px_5().py_3().child(note).into_any_element())
}

fn show(view: View) -> impl Fn(&ClickEvent, &mut Window, &mut App) + 'static {
    move |_, window, cx| {
        let Some(workspace) = Workspace::for_window(window, cx) else {
            return;
        };
        workspace.update(cx, |workspace, cx| {
            SkillsPage::open_view(workspace, view.clone(), window, cx);
        });
    }
}

fn render_waiting(waiting: &Waiting, cx: &App) -> AnyElement {
    let (explanation, label) = waiting_line(waiting);
    card(cx)
        .child(title_row(
            IconName::Sparkle,
            Color::Warning,
            format!("{} waits for you", waiting.name),
        ))
        .child(Label::new(format!("{explanation}.")))
        .child(buttons([
            main_button("view-waiting", label).on_click(show(View::Waiting(waiting.id.clone())))
        ]))
        .into_any_element()
}

fn render_learned(learned: &Learned, store: &Store, cx: &App) -> Option<AnyElement> {
    let skill = store.skills.get(&learned.skill)?;
    let change = |is_undone: bool| {
        let id = learned.id.clone();
        move |_: &ClickEvent, _: &mut Window, cx: &mut App| {
            if let Some(skills) = crate::skills(cx) {
                skills.update(cx, |skills, cx| skills.set_undone(&id, is_undone, cx));
            }
        }
    };
    if learned.is_undone {
        let (title, explanation) = if learned.is_new_skill {
            (
                format!("{} is removed", skill.name),
                "Zed will not make this skill again by itself.",
            )
        } else {
            (
                format!("{} is as it was", skill.name),
                "Zed will not make this change again by itself.",
            )
        };
        return Some(
            card(cx)
                .child(title_row(IconName::Sparkle, Color::Muted, title))
                .child(Label::new(explanation))
                .child(buttons([
                    side_button("put-back", "Put it back").on_click(change(false))
                ]))
                .into_any_element(),
        );
    }
    // Deleted, or changed again somewhere else.
    if skill.is_deleted || skill.in_use != learned.version {
        return None;
    }
    let title = if learned.is_new_skill {
        format!("New skill: {}", skill.name)
    } else {
        format!("Improved: {}", skill.name)
    };
    let before = skill
        .before(&learned.version)
        .filter(|_| !learned.is_new_skill)
        .map(|before| changed_lines(&before.content.steps, &skill.content().steps));
    let made_by = if crate::models::is_local(&learned.model) {
        format!("Made by {}. No plan usage.", learned.model_name)
    } else {
        format!("Made by {}.", learned.model_name)
    };
    Some(
        card(cx)
            .child(title_row(IconName::Sparkle, Color::Accent, title))
            .child(Label::new(learned.explanation.clone()))
            .children(before.map(|lines| crate::page::lines(&lines, cx)))
            .when(learned.is_new_skill, |this| this.child(note(made_by)))
            .child(buttons([
                main_button("view-skill", "View")
                    .on_click(show(View::Skill(learned.skill.clone()))),
                side_button("undo-skill", "Undo").on_click(change(true)),
            ]))
            .into_any_element(),
    )
}
