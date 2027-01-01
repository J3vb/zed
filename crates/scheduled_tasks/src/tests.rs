use std::collections::HashMap;

use chrono::{FixedOffset, NaiveTime, TimeZone as _, Weekday};

use super::*;
use crate::schedule::last_time;

/// Two hours ahead, so that a mistake with time zones is seen.
fn zone() -> FixedOffset {
    FixedOffset::east_opt(2 * 60 * 60).expect("a valid offset")
}

/// 21 December 2026 is a Monday.
fn december(day: u32, hour: u32, minute: u32) -> DateTime<Utc> {
    zone()
        .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
        .single()
        .expect("a valid time")
        .to_utc()
}

fn task(repeat: Repeat) -> Task {
    Task {
        id: "task".into(),
        name: "Morning summary".into(),
        prompt: "What changed?".into(),
        projects: Vec::new(),
        repeat,
        time: NaiveTime::from_hms_opt(8, 0, 0).expect("a valid time"),
        runs_on: PcKind::Laptop,
        model: "llama.cpp/Qwen4".into(),
        model_name: "Qwen4".into(),
        when_off: WhenOff::RunOnce,
        get_commits: true,
        may: Default::default(),
        counts_from: december(1, 12, 0),
        changed_at: december(1, 12, 0),
        is_deleted: false,
    }
}

fn run(id: &str, due_at: Option<DateTime<Utc>>, state: RunState) -> Run {
    let started_at = due_at.unwrap_or(december(1, 13, 0));
    Run {
        id: id.into(),
        task_id: "task".into(),
        pc: PcKind::Laptop,
        due_at,
        is_late: false,
        covers_from: started_at - TimeDelta::days(1),
        started_at,
        state,
        session: None,
        work: None,
        not_included: Vec::new(),
        seen: Default::default(),
        changed_at: started_at,
    }
}

fn runs(runs: impl IntoIterator<Item = Run>) -> HashMap<String, Run> {
    runs.into_iter().map(|run| (run.id.clone(), run)).collect()
}

#[test]
fn test_times_of_a_schedule() {
    let time = NaiveTime::from_hms_opt(8, 0, 0).expect("a valid time");
    let next = |repeat, after| next_time(repeat, time, after, &zone());
    let last = |repeat, now| last_time(repeat, time, now, &zone());

    assert_eq!(
        next(Repeat::EveryDay, december(21, 7, 59)),
        Some(december(21, 8, 0))
    );
    assert_eq!(
        next(Repeat::EveryDay, december(21, 8, 0)),
        Some(december(22, 8, 0))
    );
    // Friday to Monday.
    assert_eq!(
        next(Repeat::Weekdays, december(25, 9, 0)),
        Some(december(28, 8, 0))
    );
    assert_eq!(
        last(Repeat::Weekdays, december(27, 9, 0)),
        Some(december(25, 8, 0))
    );
    let weekly = Repeat::OnceAWeek(Weekday::Mon);
    assert_eq!(next(weekly, december(21, 8, 0)), Some(december(28, 8, 0)));
    assert_eq!(last(weekly, december(28, 7, 0)), Some(december(21, 8, 0)));
    assert_eq!(last(weekly, december(28, 8, 0)), Some(december(28, 8, 0)));
}

#[test]
fn test_many_missed_days_become_one_run() {
    let task = task(Repeat::EveryDay);
    let mut known = runs([run("one", Some(december(23, 8, 0)), RunState::Done)]);
    let now = december(29, 8, 14);
    let due_now = due(&task, &known, now, &zone()).expect("a run is due");
    assert_eq!(due_now.at, december(29, 8, 0));
    assert_eq!(due_now.covers_from, december(23, 8, 0));
    assert!(!due_now.is_late, "a quarter of an hour is on time");

    let late = due(&task, &known, december(29, 10, 0), &zone()).expect("a run is due");
    assert!(late.is_late);

    known.insert(
        "two".into(),
        run("two", Some(due_now.at), RunState::Working),
    );
    assert_eq!(due(&task, &known, now, &zone()), None);
    assert_eq!(due(&task, &known, december(30, 7, 0), &zone()), None);
    assert!(due(&task, &known, december(30, 8, 0), &zone()).is_some());
}

#[test]
fn test_looks_back_a_week_at_most() {
    let task = task(Repeat::EveryDay);
    let known = runs([run("one", Some(december(5, 8, 0)), RunState::Done)]);
    let now = december(29, 9, 0);
    let due = due(&task, &known, now, &zone()).expect("a run is due");
    assert_eq!(due.covers_from, now - TimeDelta::days(7));
}

#[test]
fn test_a_failed_run_is_covered_by_the_next_one() {
    let task = task(Repeat::EveryDay);
    let known = runs([
        run("one", Some(december(22, 8, 0)), RunState::Done),
        run(
            "two",
            Some(december(23, 8, 0)),
            RunState::Failed("no".into()),
        ),
    ]);
    assert_eq!(due(&task, &known, december(23, 9, 0), &zone()), None);
    let next = due(&task, &known, december(24, 8, 0), &zone()).expect("a run is due");
    assert_eq!(next.covers_from, december(22, 8, 0));
}

#[test]
fn test_skip_it() {
    let mut task = task(Repeat::EveryDay);
    task.when_off = WhenOff::Skip;
    let known = HashMap::new();
    assert!(due(&task, &known, december(22, 8, 5), &zone()).is_some());
    assert_eq!(due(&task, &known, december(22, 9, 0), &zone()), None);
}

#[test]
fn test_a_new_task_does_not_start_at_once() {
    let mut task = task(Repeat::EveryDay);
    task.counts_from = december(22, 10, 0);
    let known = HashMap::new();
    assert_eq!(due(&task, &known, december(22, 10, 1), &zone()), None);
    let first = due(&task, &known, december(23, 8, 0), &zone()).expect("a run is due");
    assert_eq!(first.covers_from, december(22, 8, 0));
}

#[test]
fn test_starts_again_once_after_zed_was_closed() {
    let task = task(Repeat::EveryDay);
    let at = Some(december(22, 8, 0));
    let now = december(22, 9, 0);
    let mut known = runs([run("one", at, RunState::Interrupted)]);
    assert!(due(&task, &known, now, &zone()).is_some());
    known.insert("two".into(), run("two", at, RunState::Interrupted));
    assert_eq!(due(&task, &known, now, &zone()), None);
}

#[test]
fn test_run_now_does_not_replace_the_next_run() {
    let task = task(Repeat::EveryDay);
    let mut by_hand = run("one", None, RunState::Done);
    by_hand.started_at = december(22, 7, 0);
    let due = due(&task, &runs([by_hand]), december(22, 8, 0), &zone()).expect("a run is due");
    assert_eq!(due.covers_from, december(22, 7, 0));
}

#[test]
fn test_both_pcs_get_the_same_list() {
    let now = december(22, 9, 0);
    let mut laptop = Store::default();
    laptop.save_task(task(Repeat::EveryDay), now);
    let mut desktop = Store::default();
    assert!(desktop.merge(laptop.clone()));
    assert!(!desktop.merge(laptop.clone()));

    // The clock of the desktop is behind.
    let mut changed = desktop.tasks["task"].clone();
    changed.name = "Evening summary".into();
    desktop.save_task(changed, now - TimeDelta::hours(1));
    laptop.save_run(run("one", Some(december(22, 8, 0)), RunState::Done), now);
    let before = laptop.clone();
    assert!(laptop.merge(desktop.clone()));
    assert!(desktop.merge(before));
    assert_eq!(laptop, desktop);
    assert_eq!(laptop.tasks["task"].name, "Evening summary");

    let mut deleted = laptop.tasks["task"].clone();
    deleted.is_deleted = true;
    laptop.save_task(deleted, now);
    laptop.clean_up(now);
    assert!(laptop.runs.is_empty());
    laptop.merge(desktop.clone());
    laptop.clean_up(now);
    assert!(
        laptop.listed_tasks().is_empty(),
        "it does not come back from the other PC"
    );
    assert!(desktop.merge(laptop));
    assert!(desktop.listed_tasks().is_empty());
}

#[test]
fn test_texts() {
    // The texts use the time zone of the PC.
    let at = |day, hour, minute| {
        Local
            .with_ymd_and_hms(2026, 12, day, hour, minute, 0)
            .single()
            .expect("a valid time")
            .to_utc()
    };
    let now = at(29, 8, 20);
    assert_eq!(texts::moment(at(30, 8, 0), now), "tomorrow at 08:00");
    assert_eq!(
        texts::moment(at(31, 9, 0), now),
        "Thursday 31 December at 09:00"
    );
    assert_eq!(texts::short_moment(at(29, 8, 14), now), "Today, 08:14");
    assert_eq!(texts::short_moment(at(3, 8, 0), now), "3 Dec, 08:00");

    let mut late = run("one", Some(at(29, 8, 0)), RunState::Done);
    late.is_late = true;
    late.started_at = at(29, 8, 14);
    late.covers_from = at(23, 8, 0);
    assert_eq!(
        texts::result(&late),
        "Done. Covers 23 to 29 December, the laptop was off."
    );
    assert_eq!(
        texts::chat_line(&late, now),
        "Scheduled task. Ran on the laptop, today at 08:14."
    );
    assert_eq!(
        texts::chat_catch_up(&late).as_deref(),
        Some("One summary for 23 to 29 December. The laptop was off.")
    );
    late.state = RunState::Working;
    assert_eq!(
        texts::started(&late),
        "Started at 08:14, when the laptop came back. One run for 23 to 29 December."
    );

    let files = |project: &str, files| NotIncluded {
        project: project.into(),
        files,
        pc: PcKind::Desktop,
    };
    assert_eq!(
        texts::not_included(&[files("zed", 3)]).as_deref(),
        Some("Not included: 3 files in zed on the desktop that are not in Git yet.")
    );
    assert_eq!(
        texts::not_included(&[files("zed", 1)]).as_deref(),
        Some("Not included: 1 file in zed on the desktop that is not in Git yet.")
    );
    assert_eq!(
        texts::schedule(&task(Repeat::OnceAWeek(Weekday::Mon)), PcKind::Desktop),
        "Every Monday at 08:00, on the desktop, with Qwen4"
    );
}

#[test]
fn test_time_field() {
    use crate::edit_task::parse_time;
    assert_eq!(parse_time("8:05"), NaiveTime::from_hms_opt(8, 5, 0));
    assert_eq!(parse_time(" 23.30 "), NaiveTime::from_hms_opt(23, 30, 0));
    assert_eq!(parse_time("24:00"), None);
    assert_eq!(parse_time("8"), None);
}

#[test]
fn test_a_run_follows_its_task() {
    let mut work = orchestrator::Task::new(
        uuid::Uuid::new_v4(),
        orchestrator::NewTask {
            project: "project".into(),
            title: "Fix it".into(),
            prompt: "Fix it".into(),
            kind: orchestrator::Kind::Code,
            model: None,
            start_after: None,
            model_allowed: true,
            request: None,
            may: None,
            context: None,
        },
        0,
    )
    .expect("a task");
    let mut state = |state: State, before: RunState| {
        work.state = state;
        state_of_work(&work, &before)
    };
    assert_eq!(state(State::Waiting, RunState::Working), RunState::Working);
    let failed = state(
        State::NeedsInput(Problem::Failed("the model is gone".into())),
        RunState::Working,
    );
    assert_eq!(failed, RunState::Failed("The model is gone.".into()));
    assert_eq!(
        state(State::Done(Ending::Discarded), failed.clone()),
        failed
    );
    let review = state(
        State::Review {
            conflicts: Vec::new(),
        },
        RunState::Working,
    );
    assert_eq!(
        review,
        RunState::Review(Changes {
            files: 0,
            tests: None
        })
    );
    assert_eq!(
        state(State::Done(Ending::Discarded), review),
        RunState::Done
    );
}

#[test]
fn test_the_agent_knows_what_it_may_do() {
    let now = run("one", None, RunState::Working);
    let context = |may| texts::context_for_agent(&now, may, &[], &[], "");
    let read_only = context(agent_settings::May::default());
    assert!(read_only.contains("You can read files. You cannot change files or run commands"));
    assert!(!read_only.contains("own copy"));
    let more = context(agent_settings::May {
        change_files: true,
        run_commands: true,
        use_internet: false,
    });
    assert!(more.contains("You can read files, change files, run commands."));
    assert!(more.contains("You cannot use the internet"));
    assert!(more.contains("own copy"));
}

fn scheduled_tasks(cx: &mut gpui::TestAppContext) -> Entity<ScheduledTasks> {
    cx.update(|cx| {
        cx.set_global(db::AppDatabase::test_new());
        gpui_tokio::init(cx);
        pc_link::init(cx);
        let link = PcLink::global(cx).expect("the link");
        cx.new(|cx| ScheduledTasks::new(link, Rc::new(|_| december(22, 9, 0)), cx))
    })
}

#[gpui::test]
fn test_another_model_for_a_run_that_waits(cx: &mut gpui::TestAppContext) {
    let tasks = scheduled_tasks(cx);
    tasks.update(cx, |tasks, cx| {
        let this_pc = tasks.this_pc(cx);
        let task = Task {
            runs_on: this_pc,
            ..task(Repeat::EveryDay)
        };
        tasks.store.save_task(task, december(1, 12, 0));
        // Another task is busy, so nothing starts.
        let busy = Run {
            task_id: "other".into(),
            pc: this_pc,
            ..run("busy", None, RunState::Working)
        };
        tasks.store.save_run(busy, december(22, 8, 59));
        tasks.notice_due_runs(cx);
        assert_eq!(tasks.wanted.len(), 1);
        assert!(tasks.wanted[0].due.is_some());

        tasks.want("task", None, Some("other/model".into()), cx);
        assert_eq!(tasks.wanted.len(), 1);
        assert_eq!(tasks.wanted[0].model.as_deref(), Some("other/model"));
        assert!(tasks.wanted[0].due.is_some());
    });
}

#[gpui::test]
fn test_work_on_the_other_pc_keeps_nothing_waiting(cx: &mut gpui::TestAppContext) {
    let tasks = scheduled_tasks(cx);
    tasks.read_with(cx, |tasks, cx| {
        let here = run("one", None, RunState::Working);
        assert!(tasks.works_here(&here, cx));
        let moved = Run {
            work: Some(uuid::Uuid::new_v4()),
            ..here
        };
        assert!(!tasks.works_here(&moved, cx));
    });
}

#[gpui::test]
fn test_deleting_on_the_other_pc_stops_the_run(cx: &mut gpui::TestAppContext) {
    let tasks = scheduled_tasks(cx);
    tasks.update(cx, |tasks, cx| {
        let before = december(22, 8, 0);
        tasks.store.save_task(task(Repeat::EveryDay), before);
        let run = Run {
            pc: tasks.this_pc(cx),
            ..run("one", Some(before), RunState::Working)
        };
        tasks.store.save_run(run, before);
        tasks.active.push(Active {
            run_id: "one".into(),
            chat: None,
            _changes: None,
            _starting: Job::ready(()),
        });

        let mut other = tasks.store.clone();
        let mut deleted = other.tasks["task"].clone();
        deleted.is_deleted = true;
        other.save_task(deleted, december(22, 8, 30));
        let shared = Shared {
            store: other,
            files_not_in_git: Default::default(),
        };
        tasks.take_over(shared, cx);
        assert!(tasks.active.is_empty());
        assert!(tasks.store.runs.is_empty());
    });
}
