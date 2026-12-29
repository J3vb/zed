use super::*;
use personal_network::{Action as NetworkAction, Command, Phase};

#[test]
fn one_owner_survives_repeated_commands_and_restarts_without_replaying_work() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    assert!(open(&directory).is_err());
    let root = submit(&mut engine, "Check the import")?;
    let job = next(&mut engine)?;
    let chat = job.task.chat;
    respond(&mut engine, job, plan(&[Kind::Review, Kind::Research]))?;
    let complete = next(&mut engine)?;
    let complete_id = complete.task.id;
    respond(&mut engine, complete, done("Verified once"))?;
    drop(engine);

    let mut engine = open(&directory)?;
    assert_eq!(
        engine.submit(PROJECT, root, "Check the import".to_owned())?,
        chat
    );
    assert!(
        engine
            .submit(PROJECT, root, "Different".to_owned())
            .is_err()
    );
    assert_eq!(engine.task(PROJECT, complete_id)?.state, State::Complete);
    let remaining = next(&mut engine)?;
    let task = remaining.task.id;
    assert_ne!(task, complete_id);
    let interrupted = remaining.attempt;
    drop(engine);

    let mut engine = open(&directory)?;
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.slots()?.occupied, 0);
    let pending = question(&engine, task)?;
    let state = engine.task(PROJECT, task)?.state;
    assert!(matches!(state, State::Waiting {
        question: Question::Unknown { attempt, .. }, ..
    } if attempt == interrupted));
    assert_ne!(engine.task(PROJECT, task)?.chat, chat);
    assert!(
        engine
            .answer(PROJECT, task, pending, Answer::AllowOnce)
            .is_err()
    );
    assert!(respond(&mut engine, remaining, done("Too late")).is_err());
    drop(engine);

    let mut engine = open(&directory)?;
    assert_eq!(question(&engine, task)?, pending);
    engine.answer(
        PROJECT,
        task,
        pending,
        Answer::AlreadyDone("Checked on laptop".to_owned()),
    )?;
    let summary = next(&mut engine)?;
    assert_eq!(summary.task.id, root);
    assert!(
        summary
            .history
            .iter()
            .any(|(_, text)| text.contains("Checked on laptop"))
    );
    respond(&mut engine, summary, done("Both finished"))?;
    drop(engine);
    let mut engine = open(&directory)?;
    assert!(engine.claim()?.is_none());
    let report = engine.usage(0..i64::MAX as u64, None)?;
    assert_eq!(report.total_tasks, 2);
    assert_eq!(report.local.unreported, 1);
    assert_eq!(
        engine
            .messages(PROJECT, None, 0)?
            .iter()
            .filter(|message| message.kind == MessageKind::Question)
            .count(),
        1
    );
    Ok(())
}

#[test]
fn answers_are_bound_to_the_grant_chat_and_current_question() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let access = grant(PROJECT);
    let root = submit(&mut engine, "Choose an import source")?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Ask {
            text: "Which format?".to_owned(),
        },
    )?;
    let progress = engine.progress(&access, root)?;
    assert_eq!(progress.phase, Phase::Waiting);
    let question = progress.question.context("Question")?;
    let thread = progress.thread.context("Thread")?;
    let decision = |thread: &str, option: &str| Command {
        id: Uuid::new_v4(),
        project: PROJECT.to_owned(),
        action: NetworkAction::Decision {
            thread: thread.to_owned(),
            question: question.id.clone(),
            option: option.to_owned(),
        },
    };
    let answer = decision(&thread, "answer:answer:CSV");
    let mut revoked = access.clone();
    revoked.rights.agent = false;
    assert!(engine.progress(&revoked, root).is_err());
    assert!(engine.decide(&revoked, root, &answer).is_err());
    assert!(
        engine
            .decide(&access, root, &decision("wrong", "answer:CSV"))
            .is_err()
    );
    assert!(
        engine
            .decide(&access, root, &decision(&thread, "allow_once"))
            .is_err()
    );
    assert!(
        engine
            .decide(&access, root, &decision(&thread, "answer:"))
            .is_err()
    );
    engine.decide(&access, root, &answer)?;
    assert!(engine.decide(&access, root, &answer).is_err());
    let resumed = next(&mut engine)?;
    assert!(resumed.history.iter().any(|(_, text)| text == "answer:CSV"));
    respond(&mut engine, resumed, done("Read CSV"))?;
    assert_eq!(engine.progress(&access, root)?.phase, Phase::Complete);
    Ok(())
}

#[test]
fn losing_a_database_write_rolls_back_the_split_and_its_metering() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let root = submit(&mut engine, "Split work")?;
    let running = next(&mut engine)?;
    engine.store.db.exec(
        "CREATE TRIGGER simulate_full_disk BEFORE INSERT ON tasks WHEN NEW.parent IS NOT NULL
         BEGIN SELECT RAISE(ABORT, 'disk full'); END",
    )?()?;
    assert!(respond(&mut engine, running, plan(&[Kind::Research])).is_err());
    assert!(engine.tasks(PROJECT, root)?.is_empty());
    assert!(engine.usage(0..i64::MAX as u64, None)?.by_model.is_empty());
    assert!(matches!(
        engine.task(PROJECT, root)?.state,
        State::Running { .. }
    ));
    drop(engine);
    let mut engine = open(&directory)?;
    assert!(engine.claim()?.is_none());
    let pending = question(&engine, root)?;
    engine.answer(PROJECT, root, pending, Answer::Retry)?;
    let retry = next(&mut engine)?;
    respond(&mut engine, retry, done("Complete"))?;
    assert_eq!(engine.task(PROJECT, root)?.state, State::Complete);
    Ok(())
}

#[test]
fn confirming_a_completed_tool_never_executes_it_again() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = submit(&mut engine, "Read metadata")?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::ReadFile {
                path: "books.txt".to_owned(),
            },
        },
    )?;
    let tool = next(&mut engine)?;
    assert!(tool.model().is_none());
    drop(engine);

    let mut engine = open(&directory)?;
    assert!(engine.claim()?.is_none());
    let pending = question(&engine, id)?;
    engine.answer(
        PROJECT,
        id,
        pending,
        Answer::AlreadyDone("123 books".to_owned()),
    )?;
    let model = next(&mut engine)?;
    assert_eq!(model.task.step, Step::Model);
    assert_eq!(model.task.completed_steps, 2);
    assert!(model.history.iter().any(|(_, text)| text == "123 books"));
    assert!(
        engine
            .finish(Completion {
                id,
                attempt: tool.attempt,
                outcome: Outcome::Observed("Duplicate".to_owned()),
                usage: None
            })
            .is_err()
    );
    respond(&mut engine, model, done("Complete"))?;
    assert_eq!(engine.usage(0..i64::MAX as u64, Some(id))?.local.calls, 2);
    Ok(())
}

#[test]
fn a_retry_has_a_new_attempt_and_does_not_inherit_consent() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = submit(&mut engine, "Read")?;
    let mut settings = Settings::default();
    settings
        .permissions
        .insert(Action::ReadFile, Permission::Confirm);
    engine.configure(settings.clone())?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::ReadFile {
                path: "index.txt".to_owned(),
            },
        },
    )?;
    assert!(engine.claim()?.is_none());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::AllowOnce)?;
    let job = next(&mut engine)?;
    let prior = job.attempt;
    engine.finish(Completion {
        id,
        attempt: prior,
        outcome: Outcome::Unknown,
        usage: None,
    })?;
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::Retry)?;
    assert!(engine.claim()?.is_none());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::AllowOnce)?;
    let retry = next(&mut engine)?;
    assert_ne!(retry.attempt, prior);
    engine.finish(Completion {
        id,
        attempt: retry.attempt,
        outcome: Outcome::Observed("Index".to_owned()),
        usage: None,
    })?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::ReadFile {
                path: "books.txt".to_owned(),
            },
        },
    )?;
    assert!(engine.claim()?.is_none());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::AllowOnce)?;
    settings
        .permissions
        .insert(Action::ReadFile, Permission::Deny);
    engine.configure(settings)?;
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.task(PROJECT, id)?.state, State::Failed);
    Ok(())
}
