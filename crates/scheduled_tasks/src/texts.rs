//! The sentences on the screens.

use agent_settings::May;
use chrono::{DateTime, Datelike as _, Local, NaiveDate, TimeDelta, Utc, Weekday};
use pc_link::PcKind;

use crate::{
    git_changes::ProjectPlace,
    schedule::Repeat,
    store::{Changes, NotIncluded, Run, RunState, Task, needs_own_copy},
};

pub(crate) fn sentence(text: &str) -> String {
    let mut letters = text.chars();
    let mut text: String = match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => return String::new(),
    };
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}

pub(crate) fn weekday(day: Weekday) -> &'static str {
    match day {
        Weekday::Mon => "Monday",
        Weekday::Tue => "Tuesday",
        Weekday::Wed => "Wednesday",
        Weekday::Thu => "Thursday",
        Weekday::Fri => "Friday",
        Weekday::Sat => "Saturday",
        Weekday::Sun => "Sunday",
    }
}

fn day(time: DateTime<Utc>) -> NaiveDate {
    time.with_timezone(&Local).date_naive()
}

pub(crate) fn clock(time: DateTime<Utc>) -> String {
    time.with_timezone(&Local).format("%H:%M").to_string()
}

/// Such as "today at 08:00" and "Monday 4 January at 09:00".
pub(crate) fn moment(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let date = day(time);
    let days = (date - day(now)).num_days();
    let name = match days {
        0 => "today".into(),
        1 => "tomorrow".into(),
        -1 => "yesterday".into(),
        _ => date.format("%A %-d %B").to_string(),
    };
    format!("{name} at {}", clock(time))
}

/// Such as "Today, 08:14" and "23 Dec, 08:00", for in a list.
pub(crate) fn short_moment(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let date = day(time);
    let name = if date == day(now) {
        "Today".into()
    } else {
        date.format("%-d %b").to_string()
    };
    format!("{name}, {}", clock(time))
}

/// Such as "23 to 29 December".
pub(crate) fn period(from: DateTime<Utc>, to: DateTime<Utc>) -> String {
    let (from, to) = (day(from), day(to));
    if from == to {
        to.format("%-d %B").to_string()
    } else if from.month() == to.month() {
        format!("{} to {}", from.format("%-d"), to.format("%-d %B"))
    } else {
        format!("{} to {}", from.format("%-d %B"), to.format("%-d %B"))
    }
}

pub(crate) fn schedule(task: &Task, pc: PcKind) -> String {
    let repeat = match task.repeat {
        Repeat::EveryDay => "Every day".to_string(),
        Repeat::Weekdays => "Weekdays".to_string(),
        Repeat::OnceAWeek(day) => format!("Every {}", weekday(day)),
    };
    format!(
        "{repeat} at {}, on the {}, with {}",
        task.time.format("%H:%M"),
        pc.lowercase(),
        task.model_name
    )
}

pub(crate) fn projects(task: &Task) -> String {
    let names: Vec<&str> = task
        .projects
        .iter()
        .map(|project| project.name.as_str())
        .collect();
    let word = if names.len() == 1 {
        "Project"
    } else {
        "Projects"
    };
    format!("{word}: {}. {}.", names.join(", "), may(task.may))
}

/// Such as "Changes files and runs commands".
pub(crate) fn may(may: May) -> String {
    let parts: Vec<&str> = [
        (may.change_files, "changes files"),
        (may.run_commands, "runs commands"),
        (may.use_internet, "uses the internet"),
    ]
    .into_iter()
    .filter_map(|(is_on, text)| is_on.then_some(text))
    .collect();
    let text = match parts.as_slice() {
        [] => return "Read only".into(),
        [one] => one.to_string(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    };
    let mut letters = text.chars();
    letters
        .next()
        .map(|first| first.to_uppercase().chain(letters).collect())
        .unwrap_or_default()
}

pub(crate) fn changes(changes: &Changes) -> String {
    let word = if changes.files == 1 { "file" } else { "files" };
    match &changes.tests {
        Some(tests) => format!("{} {word} changed, {tests}", changes.files),
        None => format!("{} {word} changed", changes.files),
    }
}

/// More than one day, so it is worth to tell.
fn covers_more(run: &Run) -> bool {
    run.is_late && run.started_at - run.covers_from > TimeDelta::hours(36)
}

pub(crate) fn result(run: &Run) -> String {
    match &run.state {
        RunState::Working => "Working".into(),
        RunState::NeedsInput => "The agent asks you something.".into(),
        RunState::Done if covers_more(run) => format!(
            "Done. Covers {}, the {} was off.",
            period(run.covers_from, run.started_at),
            run.pc.lowercase()
        ),
        RunState::Done => "Done".into(),
        RunState::Review(files) => changes(files),
        RunState::Stopped => "Stopped".into(),
        RunState::Failed(reason) => format!("Failed. {reason}"),
        RunState::Interrupted => "Zed was closed during this run.".into(),
    }
}

pub(crate) fn started(run: &Run) -> String {
    let time = clock(run.started_at);
    if covers_more(run) {
        format!(
            "Started at {time}, when the {} came back. One run for {}.",
            run.pc.lowercase(),
            period(run.covers_from, run.started_at)
        )
    } else {
        format!("Started at {time}.")
    }
}

/// Above the answer in the chat.
pub(crate) fn chat_line(run: &Run, now: DateTime<Utc>) -> String {
    let verb = if run.state.is_active() {
        "Runs on the"
    } else {
        "Ran on the"
    };
    let moment = moment(run.started_at, now);
    if run.state.is_active() {
        format!(
            "Scheduled task. {verb} {}, started {moment}.",
            run.pc.lowercase()
        )
    } else {
        format!("Scheduled task. {verb} {}, {moment}.", run.pc.lowercase())
    }
}

pub(crate) fn chat_catch_up(run: &Run) -> Option<String> {
    covers_more(run).then(|| {
        format!(
            "One summary for {}. The {} was off.",
            period(run.covers_from, run.started_at),
            run.pc.lowercase()
        )
    })
}

pub(crate) fn not_included(files: &[NotIncluded]) -> Option<String> {
    let pc = files.first()?.pc;
    let parts: Vec<String> = files
        .iter()
        .map(|part| {
            let word = if part.files == 1 { "file" } else { "files" };
            format!("{} {word} in {}", part.files, part.project)
        })
        .collect();
    let is_one = files.iter().map(|part| part.files).sum::<usize>() == 1;
    Some(format!(
        "Not included: {} on the {} that {} not in Git yet.",
        parts.join(", "),
        pc.lowercase(),
        if is_one { "is" } else { "are" }
    ))
}

fn abilities(may: May) -> String {
    let choices = [
        (may.change_files, "change files"),
        (may.run_commands, "run commands"),
        (may.use_internet, "use the internet"),
    ];
    let list = |is_on: bool, word: &str| {
        let parts: Vec<&str> = choices
            .iter()
            .filter_map(|(on, text)| (*on == is_on).then_some(*text))
            .collect();
        (!parts.is_empty()).then(|| parts.join(word))
    };
    let mut text = "You can read files".to_string();
    if let Some(can) = list(true, ", ") {
        text.push_str(&format!(", {can}"));
    }
    text.push('.');
    if let Some(cannot) = list(false, " or ") {
        text.push_str(&format!(
            " You cannot {cannot}. If the task needs that, say so and do the rest."
        ));
    }
    if needs_own_copy(may) {
        text.push_str(
            " You work in your own copy of the project. Do not commit and do not push: the \
             person looks at your changes first, and Zed does the rest. End with one short \
             sentence on what you changed.",
        );
    }
    text
}

/// What the agent gets next to the prompt of the person.
pub(crate) fn context_for_agent(
    run: &Run,
    may: May,
    projects: &[ProjectPlace],
    not_here: &[&str],
    changes: &str,
) -> String {
    let time = |time: DateTime<Utc>| {
        time.with_timezone(&Local)
            .format("%A %-d %B %Y %H:%M")
            .to_string()
    };
    let mut text = format!(
        "This is a scheduled task. Nobody is at the computer, so do not ask questions: give your \
         answer in one go, in the language of the task.\n\
         {}\n\
         It is now {}. The period to cover starts at {}.\n",
        abilities(may),
        time(run.started_at),
        time(run.covers_from),
    );
    if let [first, others @ ..] = projects
        && !others.is_empty()
    {
        let names: Vec<&str> = others.iter().map(|project| project.name.as_str()).collect();
        text.push_str(&format!(
            "You can only open files of {}. For {}, use what is below.\n",
            first.name,
            names.join(", ")
        ));
    }
    if !not_here.is_empty() {
        text.push_str(&format!(
            "Not on this PC, so say that you could not look at it: {}.\n",
            not_here.join(", ")
        ));
    }
    text.push_str("\nThis is what Git says about each project.\n\n");
    text.push_str(changes);
    text
}
