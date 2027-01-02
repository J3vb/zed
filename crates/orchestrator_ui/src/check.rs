//! The check of a task, as its chat and its changes show it.

use acp_thread::AcpThread;
use gpui::{AnyElement, App, Entity, prelude::*};
use orchestrator::{Check, Problem, State};
use ui::prelude::*;

use crate::{
    manager::Orchestrator,
    parts::{inset, note},
    words,
};

pub(crate) fn passed(check: &Check, pc: &str) -> String {
    let result = if check.passed { "passed" } else { "failed" };
    format!(
        "Check {result} on the {pc}: {}, {}",
        check.command,
        words::seconds(check.seconds)
    )
}

/// Under the last message of a task, when the agent did not get the check to pass.
pub(crate) fn end_note(thread: &Entity<AcpThread>, cx: &App) -> Option<AnyElement> {
    let orchestrator = Orchestrator::global(cx)?;
    let orchestrator = orchestrator.read(cx);
    let id = {
        let thread = thread.read(cx);
        orchestrator.task_of_chat(
            thread.connection().agent_id().as_ref(),
            thread.session_id().0.as_ref(),
        )?
    };
    let task = orchestrator.task(id, cx)?.row.task;
    if !matches!(task.state, State::NeedsInput(Problem::CheckFailed)) {
        return None;
    }
    let check = task.check.filter(|check| !check.passed)?;
    let time = words::seconds(check.seconds);
    let after = match check.tries {
        0 => format!("failed after {time}"),
        tries => format!("failed after {time}, try {} of {tries}", check.tried),
    };
    let card = v_flex()
        .w_full()
        .p_3()
        .gap_2()
        .rounded_md()
        .border_1()
        .border_color(cx.theme().colors().border)
        .child(
            h_flex()
                .gap_2()
                .child(
                    Icon::new(IconName::XCircle)
                        .size(IconSize::Small)
                        .color(Color::Error),
                )
                .child(Label::new(check.command).buffer_font(cx).truncate())
                .child(note(after)),
        )
        .child(
            inset(cx)
                .id("check-output")
                .gap_0()
                .max_h(rems(14.))
                .overflow_y_scroll()
                .children(words::output_lines(&check.output, cx)),
        );
    Some(div().w_full().px_5().py_3().child(card).into_any_element())
}
