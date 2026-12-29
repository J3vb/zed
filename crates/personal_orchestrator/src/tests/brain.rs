use gpui::TestAppContext;
use second_brain::{AgentWriteStatus, AgentWrites, SecondBrain, SecondBrainConfig};
use std::sync::Arc;

use super::{
    models::{NoTools, providers},
    *,
};

fn notebook(directory: &TempDir) -> Result<(Memory, Arc<AgentWrites>)> {
    let path = directory.path();
    let brain = Arc::new(SecondBrain::open(
        SecondBrainConfig::new(path.join("notebook")).with_index_path(path.join("index.sqlite")),
    )?);
    brain.ensure_project(PROJECT, None)?;
    let writes = Arc::new(AgentWrites::new(
        brain.clone(),
        path.join("agent-writes.json"),
        true,
        None,
    ));
    Ok((
        Memory::new(brain, writes.clone(), PROJECT.to_owned())?,
        writes,
    ))
}

fn project(memory: Memory) -> Result<Project> {
    let mut access = grant(PROJECT);
    access.rights.notes = true;
    Project::new(access)?.with_memory(memory)
}

#[gpui::test]
async fn agreements_are_shared_only_after_approval_in_the_right_project(cx: &mut TestAppContext) {
    project_agreement(cx)
        .await
        .expect("Use a temporary project notebook");
}

async fn project_agreement(cx: &mut TestAppContext) -> Result<()> {
    let (local, remote) = providers(cx);
    let directory = tempdir()?;
    let (memory, writes) = notebook(&directory)?;
    assert!(
        Project::new(grant(PROJECT))?
            .with_memory(memory.clone())
            .is_err()
    );
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(project(memory.clone())?)?;
    engine.attach(Project::new(grant("other"))?)?;
    let mut settings = Settings::default();
    settings
        .permissions
        .insert(Action::Remember, Permission::Allow);
    settings
        .permissions
        .insert(Action::UseCloud, Permission::Allow);
    settings.models.insert(Kind::Review, cloud("review"));
    engine.configure(settings)?;
    let root = submit(&mut engine, "Remember our import agreement")?;
    let job = next(&mut engine)?;
    let fact = "Preserve the original ISBN when importing books.";
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::Remember {
                category: Category::Agreement,
                text: fact.to_owned(),
            },
        },
    )?;
    assert!(engine.claim()?.is_none());
    assert!(writes.list()?.is_empty());
    assert!(!memory.context()?.contains(fact));
    let pending = question(&engine, root)?;
    drop(engine);

    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    let (another, _) = notebook(&tempdir()?)?;
    assert!(engine.attach(project(another)?).is_err());
    engine.attach(project(memory.clone())?)?;
    engine.answer(PROJECT, root, pending, Answer::AllowOnce)?;
    let save = next(&mut engine)?;
    engine.finish(save.run(&NoTools, &cx.to_async()).await)?;
    assert!(memory.context()?.contains(fact));
    let saved = writes.list()?;
    assert_eq!(saved.len(), 1);
    let entry = saved.first().context("Saved agreement")?;
    assert_eq!(entry.status, AgentWriteStatus::Saved);
    assert_eq!(entry.path, "projects/bookshelf/memory/agreements.md");
    let job = next(&mut engine)?;
    respond(&mut engine, job, plan(&[Kind::Research, Kind::Review]))?;
    let research = next(&mut engine)?;
    let review = next(&mut engine)?;
    let local_task = cx.spawn(async move |cx| research.run(&NoTools, &cx).await);
    let remote_task = cx.spawn(async move |cx| review.run(&NoTools, &cx).await);
    cx.run_until_parked();
    let local_request = local.only_request()?;
    let remote_request = remote.only_request()?;
    assert!(
        local_request
            .messages
            .iter()
            .any(|message| message.string_contents().contains(fact))
    );
    assert!(
        remote_request
            .messages
            .iter()
            .all(|message| !message.string_contents().contains(fact))
    );
    local.reply(done("Local check finished"))?;
    remote.reply(done("Review finished"))?;
    engine.finish(local_task.await)?;
    engine.finish(remote_task.await)?;
    assert_eq!(engine.task(PROJECT, root)?.state, State::Queued);
    writes.undo(&entry.id)?;
    assert!(!memory.context()?.contains(fact));
    Ok(())
}

#[test]
fn deduplication_never_approves_another_agents_pending_decision() -> Result<()> {
    let directory = tempdir()?;
    let (memory, writes) = notebook(&directory)?;
    let text = "Keep the weekly import on Monday.";
    assert!(
        memory
            .remember(&Category::Decision, text, false)?
            .starts_with("Pending")
    );
    assert!(
        memory
            .remember(&Category::Decision, text, true)?
            .starts_with("Pending")
    );
    assert!(!memory.context()?.contains(text));
    let entries = writes.list()?;
    assert_eq!(entries.len(), 1);
    let entry = entries.first().context("Pending decision")?;
    assert_eq!(entry.status, AgentWriteStatus::Waiting);
    assert_eq!(entry.path, "projects/bookshelf/memory/decisions.md");
    writes.approve(&entry.id)?;
    assert!(
        memory
            .remember(
                &Category::Decision,
                "Keep  the weekly import on Monday.",
                true
            )?
            .starts_with("Saved")
    );
    assert_eq!(memory.context()?.matches(text).count(), 1);
    assert_eq!(writes.list()?.len(), 1);
    Ok(())
}

#[test]
fn denied_memory_changes_leave_the_notebook_and_proposals_empty() -> Result<()> {
    let directory = tempdir()?;
    let (memory, writes) = notebook(&directory)?;
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(project(memory.clone())?)?;
    let mut settings = Settings::default();
    settings
        .permissions
        .insert(Action::Remember, Permission::Deny);
    engine.configure(settings)?;
    let root = submit(&mut engine, "Save a decision")?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::Remember {
                category: Category::Decision,
                text: "A decision".to_owned(),
            },
        },
    )?;
    assert!(engine.claim()?.is_none());
    assert!(memory.context()?.is_empty());
    assert!(writes.list()?.is_empty());
    assert_eq!(engine.task(PROJECT, root)?.state, State::Failed);
    Ok(())
}
