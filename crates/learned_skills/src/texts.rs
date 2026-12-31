//! The sentences on the screens.

use chrono::{DateTime, Local, TimeDelta, Utc};

/// Such as "2m ago", "yesterday" and "on 12 December".
pub(crate) fn ago(time: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let passed = now - time;
    if passed < TimeDelta::minutes(1) {
        return "just now".into();
    }
    if passed < TimeDelta::hours(1) {
        return format!("{}m ago", passed.num_minutes());
    }
    let date = |time: DateTime<Utc>| time.with_timezone(&Local).date_naive();
    match (date(now) - date(time)).num_days() {
        ..=0 => format!("{}h ago", passed.num_hours().max(1)),
        1 => "yesterday".into(),
        days @ 2..=6 => format!("{days} days ago"),
        _ => format!("on {}", date(time).format("%-d %B")),
    }
}

pub(crate) fn times_used(times: u32) -> String {
    match times {
        0 => "Not used yet".into(),
        1 => "Used once".into(),
        times => format!("Used {times} times"),
    }
}

pub(crate) fn sentence(error: &anyhow::Error) -> String {
    let text = format!("{error:#}");
    let mut letters = text.chars();
    let mut text: String = match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => return text,
    };
    if !text.ends_with(['.', '!', '?']) {
        text.push('.');
    }
    text
}
