//! When a task has to run. Nothing in here knows about chats or screens.

use std::collections::HashMap;

use chrono::{
    DateTime, Datelike as _, Days, NaiveDate, NaiveTime, TimeDelta, TimeZone, Utc, Weekday,
};
use pc_link::PcKind;
use serde::{Deserialize, Serialize};

use crate::store::{Run, RunState, Task};

/// A run that starts this much later still counts as on time.
pub(crate) const ON_TIME: TimeDelta = TimeDelta::minutes(15);
pub(crate) const MAX_LOOK_BACK: TimeDelta = TimeDelta::days(7);
/// How often a run may start again after Zed was closed in the middle of it.
const MAX_TRIES: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Repeat {
    EveryDay,
    Weekdays,
    OnceAWeek(Weekday),
}

impl Repeat {
    fn includes(self, day: Weekday) -> bool {
        match self {
            Self::EveryDay => true,
            Self::Weekdays => !matches!(day, Weekday::Sat | Weekday::Sun),
            Self::OnceAWeek(chosen) => chosen == day,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum WhenOff {
    RunOnce,
    Skip,
}

/// A run that should start now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Due {
    pub at: DateTime<Utc>,
    pub covers_from: DateTime<Utc>,
    /// The PC was off at the time that it should have run.
    pub is_late: bool,
}

fn at<Zone: TimeZone>(day: NaiveDate, time: NaiveTime, zone: &Zone) -> Option<DateTime<Utc>> {
    let local = day.and_time(time);
    zone.from_local_datetime(&local)
        .earliest()
        // This time does not exist on the day that summer time starts.
        .or_else(|| {
            zone.from_local_datetime(&(local + TimeDelta::hours(1)))
                .earliest()
        })
        .map(|time| time.to_utc())
}

/// The first time after `after`.
pub(crate) fn next_time<Zone: TimeZone>(
    repeat: Repeat,
    time: NaiveTime,
    after: DateTime<Utc>,
    zone: &Zone,
) -> Option<DateTime<Utc>> {
    let today = after.with_timezone(zone).date_naive();
    (0..=8)
        .filter_map(|days| today.checked_add_days(Days::new(days)))
        .filter(|day| repeat.includes(day.weekday()))
        .filter_map(|day| at(day, time, zone))
        .find(|time| *time > after)
}

/// The last time that is not after `now`.
pub(crate) fn last_time<Zone: TimeZone>(
    repeat: Repeat,
    time: NaiveTime,
    now: DateTime<Utc>,
    zone: &Zone,
) -> Option<DateTime<Utc>> {
    let today = now.with_timezone(zone).date_naive();
    (0..=8)
        .filter_map(|days| today.checked_sub_days(Days::new(days)))
        .filter(|day| repeat.includes(day.weekday()))
        .filter_map(|day| at(day, time, zone))
        .find(|time| *time <= now)
}

/// The run that this task has to do now, on whichever PC. However many times were
/// missed, it is always one run.
pub(crate) fn due<Zone: TimeZone>(
    task: &Task,
    runs: &HashMap<String, Run>,
    now: DateTime<Utc>,
    zone: &Zone,
) -> Option<Due> {
    let last = last_time(task.repeat, task.time, now, zone)?;
    if last <= task.counts_from {
        return None;
    }
    let of_this_time: Vec<&Run> = runs
        .values()
        .filter(|run| run.task_id == task.id && run.due_at.is_some_and(|due| due >= last))
        .collect();
    let was_done = of_this_time
        .iter()
        .any(|run| run.state != RunState::Interrupted);
    if was_done || of_this_time.len() >= MAX_TRIES {
        return None;
    }
    let is_late = now - last > ON_TIME;
    if is_late && task.when_off == WhenOff::Skip {
        return None;
    }
    Some(Due {
        at: last,
        covers_from: covers_from(task, runs, last, now, zone),
        is_late,
    })
}

/// Everything since the last run that worked, up to a week back.
pub(crate) fn covers_from<Zone: TimeZone>(
    task: &Task,
    runs: &HashMap<String, Run>,
    due_at: DateTime<Utc>,
    now: DateTime<Utc>,
    zone: &Zone,
) -> DateTime<Utc> {
    runs.values()
        .filter(|run| run.task_id == task.id && run.state == RunState::Done)
        .map(|run| run.started_at)
        .filter(|started| *started < now)
        .max()
        .or_else(|| last_time(task.repeat, task.time, due_at - TimeDelta::seconds(1), zone))
        .unwrap_or(now - MAX_LOOK_BACK)
        .max(now - MAX_LOOK_BACK)
}

pub(crate) fn runs_on(task: &Task, this_pc: PcKind, is_paired: bool) -> PcKind {
    if is_paired { task.runs_on } else { this_pc }
}
