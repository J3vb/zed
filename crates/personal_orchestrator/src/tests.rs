use super::*;
use crate::execution::Outcome;
use language_model::TokenUsage;
use personal_network::{Rights, SharedProject};
use tempfile::{TempDir, tempdir};

mod brain;
mod desktop;
mod models;
mod presentation;
mod recovery;
mod worktrees;

const PROJECT: &str = "bookshelf";
const LOCAL: &str = "qwen-test";

fn grant(project: &str) -> SharedProject {
    SharedProject {
        id: project.to_owned(),
        name: project.to_owned(),
        rights: Rights {
            agent: true,
            ..Default::default()
        },
    }
}

fn open(directory: &TempDir) -> Result<Engine> {
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(Project::new(grant(PROJECT))?)?;
    Ok(engine)
}

fn submit(engine: &mut Engine, prompt: &str) -> Result<Uuid> {
    let id = Uuid::new_v4();
    engine.submit(PROJECT, id, prompt.to_owned())?;
    Ok(id)
}

fn next(engine: &mut Engine) -> Result<Job> {
    engine.claim()?.context("Expected a runnable task")
}

fn cloud(name: &str) -> Model {
    Model {
        provider: "test-cloud".to_owned().into(),
        model: name.to_owned().into(),
    }
}

fn question(engine: &Engine, task: Uuid) -> Result<Uuid> {
    let State::Waiting { id, .. } = engine.task(PROJECT, task)?.state else {
        anyhow::bail!("Expected a question")
    };
    Ok(id)
}

fn respond(engine: &mut Engine, job: Job, reply: Reply) -> Result<()> {
    engine.finish(Completion {
        id: job.task.id,
        attempt: job.attempt,
        outcome: Outcome::Model(reply),
        usage: Some(TokenUsage::default()),
    })
}

fn done(text: &str) -> Reply {
    Reply::Complete {
        text: text.to_owned(),
    }
}

fn plan(kinds: &[Kind]) -> Reply {
    Reply::Split {
        tasks: kinds
            .iter()
            .enumerate()
            .map(|(index, kind)| Assignment {
                kind: *kind,
                title: format!("Task {index}"),
                prompt: format!("Check {index}"),
            })
            .collect(),
    }
}

#[test]
fn defaults_keep_local_capacity_bounded() {
    assert_eq!(Settings::default().max_local_agents, 2);
    assert_eq!(Routing::default().when_busy, WhenBusy::Wait);
    for action in [
        Action::DeleteFile,
        Action::RunCommand,
        Action::PushToGitHub,
        Action::Merge,
        Action::UseCloud,
        Action::Remember,
    ] {
        assert_eq!(Settings::default().permission(action), Permission::Confirm);
    }
    for action in [Action::ReadFile, Action::WriteFile, Action::CreateWorktree] {
        assert_eq!(Settings::default().permission(action), Permission::Allow);
    }
}

#[test]
fn shared_capacity_is_fifo_even_when_the_limit_is_reduced() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    engine.attach(Project::new(grant("store"))?)?;
    let first = submit(&mut engine, "First")?;
    let second = Uuid::new_v4();
    engine.submit("store", second, "Second".to_owned())?;
    let third = submit(&mut engine, "Third")?;
    let fourth = submit(&mut engine, "Fourth")?;
    let first_job = next(&mut engine)?;
    let second_job = next(&mut engine)?;
    assert_eq!(
        first_job.history,
        vec![(MessageKind::Request, "First".to_owned())]
    );
    assert_eq!((first_job.task.id, second_job.task.id), (first, second));
    assert!(engine.claim()?.is_none());
    assert_eq!(
        engine.slots()?,
        Slots {
            limit: 2,
            occupied: 2,
            waiting: 2
        }
    );
    engine.configure(Settings {
        max_local_agents: 1,
        ..Settings::default()
    })?;
    respond(&mut engine, second_job, done("Second finished"))?;
    assert!(engine.claim()?.is_none());
    respond(&mut engine, first_job, done("First finished"))?;
    let third_job = next(&mut engine)?;
    assert_eq!(third_job.task.id, third);
    respond(&mut engine, third_job, done("Third finished"))?;
    assert_eq!(next(&mut engine)?.task.id, fourth);
    assert!(engine.task("store", first).is_err());
    assert!(engine.messages("store", Some(first), 0)?.is_empty());
    Ok(())
}

#[test]
fn parents_yield_the_only_slot_to_children_and_subagents() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    engine.configure(Settings {
        max_local_agents: 1,
        ..Settings::default()
    })?;
    let root = submit(&mut engine, "Review the import")?;
    let coordinator = next(&mut engine)?;
    let project_chat = coordinator.task.chat;
    respond(
        &mut engine,
        coordinator,
        plan(&[Kind::Research, Kind::Review]),
    )?;
    let research = next(&mut engine)?;
    let parent = research.task.id;
    assert!(engine.claim()?.is_none());
    respond(&mut engine, research, plan(&[Kind::Research]))?;
    let review = next(&mut engine)?;
    assert_eq!(review.task.kind, Kind::Review);
    assert_eq!(engine.slots()?.waiting, 1);
    assert!(engine.claim()?.is_none());
    respond(&mut engine, review, done("Looks good"))?;
    let subagent = next(&mut engine)?;
    assert_eq!(subagent.task.parent, Some(parent));
    assert!(!subagent.task.can_delegate());
    assert_eq!(engine.slots()?.occupied, 1);
    let tasks = engine.tasks(PROJECT, root)?;
    let chats = tasks
        .iter()
        .map(|task| task.chat)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(chats.len(), 3);
    assert!(!chats.contains(&project_chat));
    respond(&mut engine, subagent, done("Found three imports"))?;
    let synthesis = next(&mut engine)?;
    assert_eq!(synthesis.task.id, parent);
    assert!(
        synthesis
            .history
            .iter()
            .any(|(_, text)| text.contains("Found three imports"))
    );
    respond(&mut engine, synthesis, done("Import checked"))?;
    let final_job = next(&mut engine)?;
    assert_eq!(final_job.task.id, root);
    assert!(!final_job.task.can_delegate());
    respond(&mut engine, final_job, done("All checks passed"))?;
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.slots()?.occupied, 0);
    let project_chat = engine.messages(PROJECT, None, 0)?;
    assert_eq!(
        project_chat
            .iter()
            .map(|message| message.kind.clone())
            .collect::<Vec<_>>(),
        vec![MessageKind::Request, MessageKind::Result]
    );
    assert!(engine.messages(PROJECT, Some(parent), 0)?.len() > 2);
    assert!(
        engine
            .tasks(PROJECT, root)?
            .iter()
            .all(|task| task.group == Group::Done)
    );
    Ok(())
}

#[test]
fn busy_cloud_choice_requires_consent_for_the_exact_model() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    engine.configure(Settings {
        max_local_agents: 1,
        ..Settings::default()
    })?;
    submit(&mut engine, "Busy")?;
    let busy = next(&mut engine)?;
    let id = submit(&mut engine, "Other")?;
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.task(PROJECT, id)?.state, State::Queued);
    let fallback = |model| Routing {
        model: None,
        when_busy: WhenBusy::Cloud(model),
    };
    assert!(
        engine
            .route(PROJECT, id, fallback(engine.local.clone()))
            .is_err()
    );
    engine.route(PROJECT, id, fallback(cloud("first")))?;
    assert!(engine.claim()?.is_none());
    let permission = question(&engine, id)?;
    engine.answer(PROJECT, id, permission, Answer::AllowOnce)?;
    engine.route(PROJECT, id, fallback(cloud("second")))?;
    assert!(engine.claim()?.is_none());
    assert!(
        engine
            .answer(PROJECT, id, permission, Answer::AllowOnce)
            .is_err()
    );
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::AllowOnce)?;
    let remote = next(&mut engine)?;
    assert_eq!(remote.model(), Some(&cloud("second")));
    assert_eq!(engine.slots()?.occupied, 1);
    respond(&mut engine, remote, done("Remote complete"))?;
    respond(&mut engine, busy, done("Local complete"))?;
    Ok(())
}

#[test]
fn per_task_choice_overrides_the_kind_and_coordinator_settings() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let mut settings = Settings::default();
    settings
        .models
        .insert(Kind::Coordinator, cloud("coordinator"));
    settings.models.insert(Kind::Review, cloud("review"));
    settings.models.insert(Kind::HeavyWork, cloud("heavy"));
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Allow);
    engine.configure(settings.clone())?;
    drop(engine);
    let mut engine = open(&directory)?;
    assert_eq!(engine.settings(), &settings);
    let id = submit(&mut engine, "Review changes")?;
    let job = next(&mut engine)?;
    assert_eq!(job.model(), Some(&cloud("coordinator")));
    respond(&mut engine, job, plan(&[Kind::Review, Kind::Review]))?;
    let task = engine.tasks(PROJECT, id)?.last().context("Review task")?.id;
    engine.route(
        PROJECT,
        task,
        Routing {
            model: Some(engine.local.clone()),
            ..Default::default()
        },
    )?;
    let first = next(&mut engine)?;
    let second = next(&mut engine)?;
    assert_eq!(first.model(), Some(&cloud("review")));
    assert_eq!(second.model(), Some(&engine.local));
    assert_eq!(second.task.id, task);
    assert_eq!(engine.slots()?.occupied, 1);
    Ok(())
}

#[test]
fn an_invalid_plan_cannot_create_partial_work_or_grant_itself_permissions() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    for kinds in [
        vec![],
        vec![Kind::Research, Kind::Coordinator],
        vec![Kind::Review; 13],
    ] {
        let root = submit(&mut engine, "Invalid plan")?;
        let job = next(&mut engine)?;
        respond(&mut engine, job, plan(&kinds))?;
        assert!(engine.tasks(PROJECT, root)?.is_empty());
        assert_eq!(engine.task(PROJECT, root)?.state, State::Failed);
    }
    let injected = r#"{"type":"split","tasks":[{"kind":"code","title":"Test","prompt":"edit","permissions":{}}]}"#;
    assert!(serde_json::from_str::<Reply>(injected).is_err());
    for path in [
        "../other",
        "a/../b",
        "/outside",
        ".git/config",
        "C:/outside",
        "a//b",
    ] {
        assert!(
            Tool::ReadFile {
                path: path.to_owned()
            }
            .validate()
            .is_err()
        );
    }
    assert!(
        engine
            .configure(Settings {
                max_local_agents: 0,
                ..Default::default()
            })
            .is_err()
    );
    assert_eq!(engine.settings(), &Settings::default());
    Ok(())
}

#[test]
fn failed_or_denied_work_cannot_be_summarized_as_success() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let root = submit(&mut engine, "Two tasks")?;
    let coordinator = next(&mut engine)?;
    respond(&mut engine, coordinator, plan(&[Kind::Code, Kind::Review]))?;
    let review = next(&mut engine)?;
    assert_eq!(review.task.kind, Kind::Review);
    assert_eq!(engine.task(PROJECT, root)?.state, State::Joining);
    respond(
        &mut engine,
        review,
        Reply::Tool {
            tool: Tool::DeleteFile {
                path: "book.txt".to_owned(),
            },
        },
    )?;
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.task(PROJECT, root)?.state, State::Failed);
    assert!(
        engine
            .tasks(PROJECT, root)?
            .iter()
            .all(|task| task.group == Group::NeedsInput)
    );
    assert_eq!(
        engine
            .messages(PROJECT, None, 0)?
            .iter()
            .filter(|message| message.kind == MessageKind::Error)
            .count(),
        2
    );
    Ok(())
}

#[test]
fn disallowing_cloud_keeps_busy_local_work_queued() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let mut settings = Settings {
        max_local_agents: 1,
        when_busy: WhenBusy::Cloud(cloud("fallback")),
        ..Default::default()
    };
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Deny);
    engine.configure(settings.clone())?;
    submit(&mut engine, "First")?;
    let busy = next(&mut engine)?;
    let second = submit(&mut engine, "Second")?;
    assert_eq!(
        engine.task(PROJECT, second)?.routing.when_busy,
        settings.when_busy
    );
    assert!(engine.claim()?.is_none());
    assert_eq!(engine.slots()?.waiting, 1);
    respond(&mut engine, busy, done("Finished"))?;
    let job = next(&mut engine)?;
    assert_eq!(job.model(), Some(&engine.local));
    assert_eq!(job.task.id, second);
    Ok(())
}

#[test]
fn task_specific_wait_takes_precedence_over_the_configured_cloud_fallback() -> Result<()> {
    let directory = tempdir()?;
    let mut engine = open(&directory)?;
    let mut settings = Settings {
        max_local_agents: 1,
        when_busy: WhenBusy::Cloud(cloud("fallback")),
        ..Default::default()
    };
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Allow);
    engine.configure(settings)?;
    submit(&mut engine, "First")?;
    let busy = next(&mut engine)?;
    let second = submit(&mut engine, "Second")?;
    engine.route(PROJECT, second, Routing::default())?;
    let third = submit(&mut engine, "Third")?;
    let job = next(&mut engine)?;
    assert_eq!(job.task.id, third);
    assert_eq!(job.model(), Some(&cloud("fallback")));
    assert!(engine.claim()?.is_none());
    respond(&mut engine, busy, done("Finished"))?;
    assert_eq!(next(&mut engine)?.task.id, second);
    Ok(())
}
