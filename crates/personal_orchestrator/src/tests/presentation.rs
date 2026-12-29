use personal_network::coordinator::{
    Archive, Board, Choice, MessageType, Operation, PromptKind, Report, Section, TASK_PAGE_SIZE,
    TaskKind, View,
};

use super::*;

fn chat(engine: &Engine, selected: Option<Uuid>, pages: Archive, remote: bool) -> Result<Board> {
    let Report::Chat(board) = engine.report(
        PROJECT,
        View::Chat {
            task: selected,
            before: None,
            pages,
        },
        remote,
    )?
    else {
        anyhow::bail!("Expected chat")
    };
    Ok(board)
}

fn start(engine: &mut Engine, text: &str, remote: bool) -> Result<Uuid> {
    let id = Uuid::new_v4();
    engine.operate(
        PROJECT,
        id,
        Operation::NewTask {
            kind: TaskKind::Research,
            text: text.into(),
        },
        remote,
    )?;
    engine
        .tasks(PROJECT, id)?
        .first()
        .map(|task| task.id)
        .context("New task")
}

#[test]
fn task_follow_up_keeps_its_chat_and_counts_the_task_once() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = start(&mut engine, "Find imports", false)?;
    let first = next(&mut engine)?;
    let thread = first.task.chat;
    respond(&mut engine, first, done("CSV"))?;
    let summary = next(&mut engine)?;
    respond(&mut engine, summary, done("Found CSV"))?;
    let routing = Routing {
        model: Some(cloud("new-choice")),
        ..Default::default()
    };
    engine.route(PROJECT, id, routing)?;
    let before = chat(&engine, Some(id), Archive::default(), false)?;
    let row = before.tasks.first().context("Done")?;
    assert_eq!(row.section, Section::Done);
    assert_eq!(row.model, LOCAL);
    assert!(row.next_model.contains("new-choice"));
    engine.operate(
        PROJECT,
        Uuid::new_v4(),
        Operation::FollowUp {
            task: id,
            text: "Check TSV too".into(),
        },
        false,
    )?;
    assert!(engine.claim()?.is_none());
    let ask = question(&engine, id)?;
    let remote = chat(&engine, Some(id), Archive::default(), true)?;
    assert_eq!(
        remote.prompts.first().context("Cloud prompt")?.kind,
        PromptKind::OnLaptop
    );
    assert!(
        engine
            .operate(
                PROJECT,
                Uuid::new_v4(),
                Operation::Answer {
                    task: id,
                    question: ask,
                    choice: Choice::AllowOnce
                },
                true
            )
            .is_err()
    );
    assert!(
        !remote
            .prompts
            .first()
            .context("Remote request")?
            .can_always_allow
    );
    assert!(
        chat(&engine, Some(id), Archive::default(), false)?
            .prompts
            .first()
            .context("Local request")?
            .can_always_allow
    );
    engine.allow_always(PROJECT, id, ask)?;
    assert!(engine.allow_always(PROJECT, id, ask).is_err());
    let follow_up = next(&mut engine)?;
    assert_eq!(follow_up.task.chat, thread);
    assert_eq!(follow_up.model(), Some(&cloud("new-choice")));
    respond(&mut engine, follow_up, done("No TSV"))?;
    assert!(engine.claim()?.is_none());
    drop(engine);
    let engine = open(&directory)?;
    assert_eq!(
        engine.settings().permission(Action::UseCloud),
        Permission::Allow
    );
    assert!(engine.pending_projects()?.is_empty());
    let usage = engine.meter(Some(PROJECT), 0, i64::MAX as u64)?;
    assert_eq!(usage.completed, 1);
    assert_eq!(usage.by_model.len(), 2);
    assert_eq!(usage.local.calls, 2);
    let board = chat(&engine, Some(id), Archive::default(), false)?;
    assert!(
        board
            .lines
            .iter()
            .any(|line| line.kind == MessageType::Answer && line.text == "Check TSV too")
    );
    assert_eq!(board.lines.last().context("Latest reply")?.text, "No TSV");
    Ok(())
}

#[test]
fn old_profiles_and_large_projects_page_reviews_failures_and_done_independently() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let root = submit(&mut engine, "First plan")?;
    let plan_job = next(&mut engine)?;
    respond(&mut engine, plan_job, plan(&[Kind::Research]))?;
    let id = engine.tasks(PROJECT, root)?.first().context("Research")?.id;
    let mut archived = engine.task(PROJECT, id)?;
    archived.state = State::Complete;
    engine.store.save(&archived)?;
    for index in 0..105 {
        archived.id = Uuid::new_v4();
        archived.title = format!("Previous task {index}");
        archived.state = if index == 1 {
            State::Failed
        } else {
            State::Complete
        };
        archived.needs_review = index == 0;
        engine.store.save(&archived)?;
        engine
            .store
            .message(&archived, MessageKind::Result, "Short result")?;
    }
    let mut coordinator = engine.task(PROJECT, root)?;
    coordinator.state = State::Complete;
    engine.store.save(&coordinator)?;
    engine.store.db.exec("UPDATE tasks SET phase='finished'")?()?;
    engine.store.db.exec("PRAGMA user_version=1")?()?;
    drop(engine);
    let engine = open(&directory)?;
    let first = chat(&engine, None, Archive::default(), false)?;
    assert_eq!(
        first.archived,
        Archive {
            failed: 1,
            review: 1,
            done: 104
        }
    );
    assert_eq!(first.tasks.len(), TASK_PAGE_SIZE as usize + 2);
    assert!(!first.tasks.iter().any(|row| row.id == id));
    let last = chat(
        &engine,
        Some(id),
        Archive {
            done: u32::MAX,
            ..Default::default()
        },
        false,
    )?;
    assert_eq!(last.pages.done, 3);
    assert_eq!(last.tasks.len(), 10);
    assert_eq!(last.tasks.iter().filter(|row| row.id == id).count(), 1);
    assert!(engine.pending_projects()?.is_empty());
    assert!(engine.active_tasks()?.is_empty());
    Ok(())
}

#[test]
fn a_shared_desktop_can_answer_an_ordinary_laptop_question_but_cannot_choose_cloud() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = start(&mut engine, "Find authors", false)?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Ask {
            text: "Which format?".into(),
        },
    )?;
    let board = chat(&engine, None, Archive::default(), true)?;
    let prompt = board.prompts.first().context("Prompt")?;
    assert_eq!(prompt.kind, PromptKind::Input);
    let operation = Operation::Answer {
        task: id,
        question: prompt.id,
        choice: Choice::Text("CSV".into()),
    };
    engine.operate(PROJECT, Uuid::new_v4(), operation.clone(), true)?;
    assert!(
        engine
            .operate(PROJECT, Uuid::new_v4(), operation, true)
            .is_err()
    );
    let other = start(&mut engine, "Only local", true)?;
    assert!(
        engine
            .route(
                PROJECT,
                other,
                Routing {
                    model: Some(cloud("not allowed")),
                    ..Default::default()
                }
            )
            .is_err()
    );
    assert_eq!(engine.pending_projects()?, vec![PROJECT]);
    Ok(())
}

#[test]
fn remote_usage_and_task_history_are_limited_to_the_attached_project() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    engine.attach(Project::new(grant("other"))?)?;
    let root = Uuid::new_v4();
    engine.submit("other", root, "Separate project".into())?;
    let job = next(&mut engine)?;
    respond(&mut engine, job, plan(&[Kind::Review]))?;
    let job = next(&mut engine)?;
    let task = job.task.id;
    respond(&mut engine, job, done("Private result"))?;
    let local = engine.meter(None, 0, i64::MAX as u64)?;
    assert_eq!(local.completed, 1);
    let Report::Usage(usage) = engine.report(
        PROJECT,
        View::Usage {
            from: 0,
            until: i64::MAX as u64,
        },
        true,
    )?
    else {
        anyhow::bail!("Expected usage")
    };
    assert_eq!(usage.completed, 0);
    assert!(usage.by_model.is_empty());
    assert!(chat(&engine, Some(task), Archive::default(), true).is_err());
    assert!(
        chat(&engine, None, Archive::default(), true)?
            .lines
            .is_empty()
    );
    Ok(())
}

#[test]
fn a_cloud_prompt_can_be_rerouted_without_granting_cloud_permission() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let id = start(&mut engine, "Inspect", false)?;
    engine.route(
        PROJECT,
        id,
        Routing {
            model: Some(cloud("review")),
            ..Default::default()
        },
    )?;
    assert!(engine.claim()?.is_none());
    let prompt = question(&engine, id)?;
    engine.route(PROJECT, id, Routing::default())?;
    assert!(engine.allow_always(PROJECT, id, prompt).is_err());
    assert_eq!(
        next(&mut engine)?.model(),
        Some(&Model::local(LOCAL.to_string().into()))
    );
    Ok(())
}
