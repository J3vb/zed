//! What the screens say about a task.

use chrono::{DateTime, Datelike as _, Local};
use gpui::App;
use orchestrator::{Ending, Group, Problem, State, WaitingFor};

use ui::prelude::*;

use crate::manager::Shown;

const MINUTE: i64 = 60 * 1000;
pub(crate) const RUNNING_CHECK: &str = "running the check";

fn local_time(time: i64) -> Option<DateTime<Local>> {
    Some(DateTime::from_timestamp_millis(time)?.with_timezone(&Local))
}

/// As "14:32", with the day in front when it was not today.
pub(crate) fn clock(time: i64, now: i64) -> String {
    let (Some(time), Some(now)) = (local_time(time), local_time(now)) else {
        return "earlier".into();
    };
    if time.num_days_from_ce() == now.num_days_from_ce() {
        time.format("%H:%M").to_string()
    } else {
        time.format("%-d %b %H:%M").to_string()
    }
}

pub(crate) fn how_long(since: i64, now: i64) -> String {
    match (now - since).max(0) / MINUTE {
        0 => "now".into(),
        minutes @ 1..60 => format!("{minutes}m"),
        minutes => format!("{}h {}m", minutes / 60, minutes % 60),
    }
}

pub(crate) fn seconds(seconds: u64) -> String {
    match seconds {
        0..60 => format!("{seconds}s"),
        seconds => format!("{}m {}s", seconds / 60, seconds % 60),
    }
}

pub(crate) fn output_lines(output: &str, cx: &App) -> Vec<Label> {
    output
        .lines()
        .map(|line| {
            Label::new(line.replace(' ', "\u{a0}"))
                .size(LabelSize::Small)
                .buffer_font(cx)
        })
        .collect()
}

pub(crate) fn files(count: usize) -> String {
    match count {
        1 => "1 file".into(),
        count => format!("{count} files"),
    }
}

pub(crate) fn agent_name(agent: &str) -> &str {
    match agent {
        agent_servers::CLAUDE_AGENT_ID => "Claude",
        agent_servers::CODEX_ID => "ChatGPT",
        agent => agent,
    }
}

/// Where a task stands in the list. One that worked on a PC that is off waits.
pub(crate) fn group(shown: &Shown) -> Group {
    match shown.row.task.group() {
        Group::Working if shown.off_since.is_some() => Group::Waiting,
        group => group,
    }
}

/// The second line of a task in the list.
pub(crate) fn line(shown: &Shown, local_model: Option<&str>, now: i64) -> String {
    let task = &shown.row.task;
    let pc = shown.pc.label();
    if let Some(since) = shown.off_since
        && !matches!(task.state, State::Done(_))
    {
        return match task.state {
            State::Review { .. } => format!("{pc} off, approve later"),
            _ => format!("{pc} off since {}", clock(since, now)),
        };
    }
    if let (State::Working { doing, .. }, Some(check)) = (&task.state, &task.check)
        && !check.passed
        && doing.as_deref() != Some(RUNNING_CHECK)
    {
        return format!(
            "{pc}, fixing the check, try {} of {}",
            check.tried, check.tries
        );
    }
    let text = match &task.state {
        State::Waiting => match &shown.row.waiting_for {
            Some(WaitingFor::Task(title)) => format!("starts after {title}"),
            Some(WaitingFor::Slot) => "waiting for a local slot".into(),
            Some(WaitingFor::LocalModel) => {
                format!("waiting for {}", local_model.unwrap_or("a local model"))
            }
            None => "starts now".into(),
        },
        State::Working { since, doing, .. } => format!(
            "{}, {}",
            doing.as_deref().unwrap_or("starting"),
            how_long(*since, now)
        ),
        State::NeedsInput(problem) => match problem {
            Problem::Permission(wants) | Problem::Question(wants) => wants.clone(),
            Problem::UseModel(model) => format!("wants to use {}", model.name),
            Problem::SignIn(agent) => {
                return format!(
                    "Sign in to {} on the {} first",
                    agent_name(agent),
                    shown.pc.lowercase()
                );
            }
            Problem::Stopped { .. } if task.files.is_empty() => "stopped".into(),
            Problem::Stopped { .. } => {
                format!("stopped, {} changed", files(task.files.len()))
            }
            Problem::Interrupted { .. } => "run the command again?".into(),
            Problem::Failed(_) => "failed".into(),
            Problem::CheckFailed => "check still fails".into(),
        },
        State::Review { conflicts } if !conflicts.is_empty() => {
            format!("does not fit on {}", target(shown))
        }
        State::Review { .. } => format!("{} changed", files(task.files.len())),
        State::Done(Ending::Approved) => "approved".into(),
        State::Done(Ending::Discarded) => "discarded".into(),
        State::Done(Ending::NoChanges) => "done".into(),
    };
    format!("{pc}, {text}")
}

/// The branch that gets the changes.
pub(crate) fn target(shown: &Shown) -> &str {
    shown
        .row
        .task
        .worktree
        .as_ref()
        .map_or("the project", |worktree| worktree.into.as_str())
}

/// At the top of the chat of a task.
pub(crate) fn status(shown: &Shown, now: i64) -> Option<String> {
    if let Some(since) = shown.off_since
        && !matches!(shown.row.task.state, State::Done(_))
    {
        return Some(format!(
            "{} off since {}",
            shown.pc.label(),
            clock(since, now)
        ));
    }
    match &shown.row.task.state {
        State::Working { since, .. } => Some(format!(
            "Working on the {}, {}",
            shown.pc.lowercase(),
            how_long(*since, now)
        )),
        State::Waiting => Some("Waiting".into()),
        State::NeedsInput(Problem::Stopped { .. }) => Some("Stopped".into()),
        State::NeedsInput(Problem::Failed(_)) => Some("Failed".into()),
        State::NeedsInput(Problem::CheckFailed) => Some("Check failed".into()),
        State::Done(Ending::Approved) => Some("Approved".into()),
        State::Done(Ending::Discarded) => Some("Discarded".into()),
        State::Done(Ending::NoChanges) => Some("Done".into()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use orchestrator::{Kind, Model, NewTask, Task, TaskId, worktree::ChangedFile};
    use pc_link::PcKind;

    use super::*;
    use crate::board::Row;

    fn shown(state: State) -> Shown {
        let new = NewTask {
            project: "bookshelf".into(),
            title: "Search".into(),
            prompt: "Make search faster".into(),
            kind: Kind::Code,
            model: None,
            start_after: None,
            model_allowed: false,
            request: None,
            may: None,
            context: None,
        };
        let mut task = Task::new(TaskId::nil(), new, 0).unwrap();
        task.state = state;
        task.files = ["one.rs", "two.rs"]
            .map(|path| ChangedFile {
                path: path.into(),
                added: 1,
                removed: 0,
            })
            .into();
        Shown {
            row: Row {
                task,
                waiting_for: None,
                question: None,
            },
            pc: PcKind::Laptop,
            off_since: None,
        }
    }

    #[test]
    fn test_lines() {
        let working = State::Working {
            since: 0,
            doing: Some("reading files".into()),
            command: None,
        };
        for (state, expected) in [
            (working, "Laptop, reading files, 6m"),
            (State::Waiting, "Laptop, starts now"),
            (
                State::Review {
                    conflicts: Vec::new(),
                },
                "Laptop, 2 files changed",
            ),
            (
                State::NeedsInput(Problem::Stopped {
                    by: "desktop".into(),
                    at: 0,
                }),
                "Laptop, stopped, 2 files changed",
            ),
            (
                State::NeedsInput(Problem::SignIn("codex-acp".into())),
                "Sign in to ChatGPT on the laptop first",
            ),
            (
                State::NeedsInput(Problem::UseModel(Model {
                    agent: "claude-acp".into(),
                    model: None,
                    name: "Claude".into(),
                })),
                "Laptop, wants to use Claude",
            ),
            (State::Done(Ending::NoChanges), "Laptop, done"),
        ] {
            assert_eq!(line(&shown(state), Some("Qwen"), 6 * MINUTE), expected);
        }
    }

    #[test]
    fn test_a_pc_that_is_off() {
        let mut off = shown(State::Working {
            since: 0,
            doing: None,
            command: None,
        });
        off.off_since = Some(0);
        assert_eq!(group(&off), Group::Waiting);
        assert!(line(&off, None, MINUTE).starts_with("Laptop off since "));
        off.row.task.state = State::Review {
            conflicts: Vec::new(),
        };
        assert_eq!(group(&off), Group::Review);
        assert_eq!(line(&off, None, MINUTE), "Laptop off, approve later");
    }

    #[test]
    fn test_how_long() {
        assert_eq!(how_long(0, 59_999), "now");
        assert_eq!(how_long(0, 60_000), "1m");
        assert_eq!(how_long(0, 125 * MINUTE), "2h 5m");
        assert_eq!(how_long(10, 0), "now");
    }
}
