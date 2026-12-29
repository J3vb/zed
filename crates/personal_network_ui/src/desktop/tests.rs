use super::*;
use personal_network::{Phase, Problem, Response, Rights};

fn project(name: &str) -> SharedProject {
    SharedProject {
        id: name.into(),
        name: name.into(),
        rights: Rights {
            edit: true,
            agent: true,
            terminal: true,
            notes: true,
        },
    }
}

fn desktop() -> Desktop {
    let mut desktop = Desktop {
        connected: true,
        projects: vec![project("alpha"), project("beta")],
        ..Desktop::default()
    };
    desktop.select(Selection {
        project: "alpha".into(),
        ..Selection::default()
    });
    desktop
}

fn prepare(desktop: &mut Desktop, action: Action, draft: Draft) -> Command {
    let command = Command {
        id: Uuid::new_v4(),
        project: desktop.selection.project.clone(),
        action,
    };
    desktop
        .drafts
        .insert(desktop.selection.clone(), draft.clone());
    desktop.pending = Some(Pending {
        delivery: Delivery::Submitted,
        selection: desktop.selection.clone(),
        draft,
        command: command.clone(),
    });
    command
}

fn prompt(desktop: &mut Desktop) -> Command {
    let draft = Draft {
        text: "prompt".into(),
        ..Draft::default()
    };
    prepare(
        desktop,
        Action::Prompt {
            thread: None,
            text: draft.text.clone(),
        },
        draft,
    )
}

fn acknowledge(desktop: &mut Desktop, command: Command) {
    let id = command.id;
    desktop.received(
        Request::Submit(command),
        Response::Status(Some(Update {
            id,
            sequence: 1,
            progress: Progress::new(Phase::Queued, ""),
        })),
    );
}

fn changes(desktop: &mut Desktop, id: Uuid, phase: Phase, thread: Option<String>) {
    desktop.received(
        Request::Changes {
            project: "alpha".into(),
            after: 1,
        },
        Response::Changes {
            reset: false,
            updates: vec![Update {
                id,
                sequence: 3,
                progress: Progress {
                    thread,
                    ..Progress::new(phase, "response")
                },
            }],
        },
    );
}

#[test]
fn reconnect_checks_the_original_id_first_and_never_resends() -> Result<()> {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    desktop.disconnect(None)?;
    desktop.connected = true;
    desktop.synchronize(vec![project("alpha")]);
    let status = desktop
        .pending_requests
        .pop_front()
        .context("missing status")?;
    assert!(matches!(status, Request::Status { id, .. } if id == command.id));
    assert!(desktop.checking() && !desktop.can_retry());
    assert!(
        !desktop
            .pending_requests
            .iter()
            .any(|request| matches!(request, Request::Submit(_)))
    );
    desktop.received(status, Response::Status(None));
    assert!(desktop.can_abandon() && desktop.can_retry());
    desktop.abandon(command.id);
    assert_eq!(desktop.draft().text, "prompt");
    assert!(!desktop.waiting() && !desktop.can_retry());
    Ok(())
}

#[test]
fn acceptance_keeps_the_draft_until_the_turn_actually_starts() {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let id = command.id;
    acknowledge(&mut desktop, command);
    assert_eq!(desktop.draft().text, "prompt");
    changes(&mut desktop, id, Phase::Running, Some("thread".into()));
    assert_eq!(desktop.selection.item.as_deref(), Some("thread"));
    assert!(desktop.drafts.is_empty());
    assert_eq!(
        desktop
            .thread
            .as_ref()
            .map(|progress| progress.text.as_str()),
        Some("response")
    );
}

#[test]
fn late_answers_do_not_open_a_thread_in_a_different_project() {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let id = command.id;
    desktop.select(Selection {
        project: "beta".into(),
        ..Selection::default()
    });
    acknowledge(&mut desktop, command);
    changes(&mut desktop, id, Phase::Complete, Some("thread".into()));
    assert!(desktop.last_result().is_none());
    assert!(desktop.selection.item.is_none());
    assert!(desktop.thread.is_none());
    assert_eq!(desktop.results().count(), 0);
    desktop.select(Selection {
        project: "alpha".into(),
        ..Selection::default()
    });
    assert_eq!(desktop.last_result().map(|update| update.id), Some(id));
}

#[test]
fn late_success_cannot_remove_new_text_or_switch_away_from_it() {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let id = command.id;
    acknowledge(&mut desktop, command);
    desktop
        .drafts
        .entry(desktop.selection.clone())
        .or_default()
        .text = "next".into();
    changes(&mut desktop, id, Phase::Complete, Some("thread".into()));
    assert_eq!(desktop.draft().text, "next");
    assert!(desktop.selection.item.is_none());
}

#[test]
fn failed_unknown_and_rejected_commands_keep_the_draft() {
    for phase in [
        Phase::Failed,
        Phase::Unknown,
        Phase::Interrupted,
        Phase::Expired,
    ] {
        let mut desktop = desktop();
        let command = prompt(&mut desktop);
        let id = command.id;
        acknowledge(&mut desktop, command);
        changes(&mut desktop, id, phase, None);
        assert_eq!(desktop.draft().text, "prompt");
        assert!(!desktop.waiting() && !desktop.can_retry());
    }
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    desktop.received(Request::Submit(command), Response::Error(Problem::Storage));
    assert_eq!(desktop.draft().text, "prompt");
    assert!(!desktop.waiting() && !desktop.can_retry());
}

fn load(desktop: &mut Desktop, version: &str, text: &str) {
    desktop.received(
        Request::Read {
            project: "alpha".into(),
            query: Query::Document {
                path: "x".into(),
                known_version: None,
            },
        },
        Response::Document {
            path: "x".into(),
            text: text.into(),
            version: version.into(),
        },
    );
}

#[test]
fn second_save_uses_new_version_without_losing_edits_typed_in_flight() {
    let mut desktop = desktop();
    desktop.select(Selection {
        project: "alpha".into(),
        tab: Tab::Files,
        item: Some("x".into()),
    });
    load(&mut desktop, "v1", "original");
    let mut draft = desktop.draft();
    draft.text = "first edit".into();
    let command = prepare(
        &mut desktop,
        Action::Edit {
            path: "x".into(),
            version: "v1".into(),
            text: draft.text.clone(),
        },
        draft,
    );
    let id = command.id;
    acknowledge(&mut desktop, command);
    desktop
        .drafts
        .entry(desktop.selection.clone())
        .or_default()
        .text = "newer".into();
    load(&mut desktop, "v2", "first edit");
    assert_eq!(desktop.draft().version, "v1");
    assert!(desktop.draft().incoming.is_none());
    assert!(desktop.executing_selection());
    changes(&mut desktop, id, Phase::Complete, None);
    assert!(!desktop.executing_selection());
    assert!(desktop.awaiting_file_version());
    load(&mut desktop, "v2", "first edit");
    assert!(!desktop.awaiting_file_version());
    assert_eq!(desktop.draft().version, "v2");
    assert_eq!(desktop.draft().text, "newer");
    assert!(desktop.draft().incoming.is_none());
}

#[test]
fn conflicting_versions_require_an_explicit_choice() -> Result<()> {
    for keep in [true, false] {
        let mut desktop = desktop();
        desktop.select(Selection {
            project: "alpha".into(),
            tab: Tab::Files,
            item: Some("x".into()),
        });
        load(&mut desktop, "v1", "original");
        desktop
            .drafts
            .entry(desktop.selection.clone())
            .or_default()
            .text = "mine".into();
        load(&mut desktop, "v2", "theirs");
        let draft = desktop
            .drafts
            .get_mut(&desktop.selection)
            .context("missing draft")?;
        assert_eq!(draft.text, "mine");
        assert_eq!(draft.version, "v1");
        assert_eq!(
            draft.incoming.as_ref().map(|(_, text)| text.as_str()),
            Some("theirs")
        );
        desktop.resolve_conflict(desktop.generation, "v2", keep);
        let draft = desktop.draft();
        assert_eq!(draft.version, "v2");
        assert_eq!(draft.text, if keep { "mine" } else { "theirs" });
        assert!(draft.incoming.is_none());
    }
    Ok(())
}

#[test]
fn lost_rights_hide_previous_results_and_the_open_thread() {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let id = command.id;
    acknowledge(&mut desktop, command);
    changes(&mut desktop, id, Phase::Running, Some("thread".into()));
    assert!(desktop.thread.is_some());
    let mut reduced = project("alpha");
    reduced.rights.agent = false;
    desktop.synchronize(vec![reduced]);
    assert!(desktop.thread.is_none());
    assert!(desktop.last_result().is_none());
    assert!(desktop.selection.tab == Tab::Files);
}

#[test]
fn old_conflict_buttons_cannot_replace_a_newer_version_or_another_selection() {
    let mut desktop = desktop();
    desktop.select(Selection {
        project: "alpha".into(),
        tab: Tab::Files,
        item: Some("x".into()),
    });
    let version = Uuid::new_v4();
    load(&mut desktop, &version.to_string(), "original");
    assert_eq!(desktop.draft().known_version(), Some(version));
    desktop
        .drafts
        .entry(desktop.selection.clone())
        .or_default()
        .text = "local".into();
    let previous = Uuid::new_v4();
    load(&mut desktop, &previous.to_string(), "previous");
    let generation = desktop.generation;
    let latest = Uuid::new_v4();
    load(&mut desktop, &latest.to_string(), "latest");
    desktop.resolve_conflict(generation, &previous.to_string(), false);
    assert_eq!(desktop.draft().known_version(), Some(latest));
    assert_eq!(desktop.draft().text, "local");
    assert_eq!(desktop.generation, generation);
    desktop.select(desktop.selection.clone());
    desktop.resolve_conflict(generation, &latest.to_string(), false);
    assert_eq!(desktop.draft().text, "local");
    desktop.resolve_conflict(desktop.generation, &latest.to_string(), false);
    assert_eq!(desktop.draft().text, "latest");
    assert!(desktop.draft().incoming.is_none());
}

#[test]
fn only_a_status_reply_can_release_an_unconfirmed_command() -> Result<()> {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let original = desktop.selection.clone();
    desktop.error = Some("unrelated file read failed".into());
    desktop.abandon(command.id);
    assert!(desktop.waiting() && !desktop.can_abandon());
    desktop.disconnect(None)?;
    desktop.connected = true;
    desktop.synchronize(Vec::new());
    let status = desktop
        .pending_requests
        .pop_front()
        .context("missing status")?;
    desktop.received(status, Response::Error(Problem::Denied));
    assert!(desktop.selection.project.is_empty());
    assert!(desktop.can_abandon() && !desktop.can_retry());
    desktop.abandon(Uuid::new_v4());
    assert!(desktop.waiting());
    desktop.abandon(command.id);
    assert!(!desktop.waiting());
    assert_eq!(
        desktop
            .drafts
            .get(&original)
            .map(|draft| draft.text.as_str()),
        Some("prompt")
    );
    Ok(())
}

#[test]
fn late_receipt_uses_the_most_recent_change_exactly_once() {
    let mut desktop = desktop();
    let command = prompt(&mut desktop);
    let id = command.id;
    changes(&mut desktop, id, Phase::Complete, Some("thread".into()));
    acknowledge(&mut desktop, command.clone());
    let generation = desktop.generation;
    assert!(!desktop.waiting() && desktop.accepted.is_empty());
    assert_eq!(desktop.selection.item.as_deref(), Some("thread"));
    assert_eq!(desktop.last_result().map(|update| update.sequence), Some(3));
    acknowledge(&mut desktop, command);
    assert_eq!(desktop.generation, generation);
    assert_eq!(desktop.last_result().map(|update| update.sequence), Some(3));
}

#[test]
fn spoken_text_joins_what_was_already_typed() {
    let mut desktop = desktop();
    let selection = desktop.selection.clone();
    let generation = desktop.generation;
    desktop.add_to_draft(&selection, "");
    assert_eq!(desktop.generation, generation);
    desktop.add_to_draft(&selection, "Fix the search");
    desktop.add_to_draft(&selection, "and test it.");
    assert_eq!(desktop.draft().text, "Fix the search and test it.");
    assert!(desktop.generation > generation);
}
