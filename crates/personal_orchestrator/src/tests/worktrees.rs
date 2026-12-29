use std::{fs, path::PathBuf, sync::Arc};

use futures::future::LocalBoxFuture;
use git::repository::{GitRepository as _, RealGitRepository};
use gpui::{AsyncApp, TestAppContext};
use smol::process::Command;

use super::{models::NoTools, *};

async fn git(path: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        .current_dir(path)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=.git/disabled-hooks",
        ])
        .args(args)
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "Test repository error: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

struct Repository {
    _directory: TempDir,
    main: PathBuf,
    worktrees: PathBuf,
    handle: Arc<RealGitRepository>,
}

impl Repository {
    async fn new(cx: &TestAppContext) -> Result<Self> {
        cx.executor().allow_parking();
        let directory = tempdir()?;
        let main = directory.path().join("main");
        let worktrees = directory.path().join("tasks");
        fs::create_dir_all(&main)?;
        fs::create_dir_all(&worktrees)?;
        git(&main, &["init", "--template=", "-b", "dev"]).await?;
        git(
            &main,
            &["config", "--local", "core.hooksPath", ".git/disabled-hooks"],
        )
        .await?;
        git(&main, &["commit", "--allow-empty", "-m", "Base"]).await?;
        let handle = Arc::new(RealGitRepository::new(
            &main.join(".git"),
            None,
            Some("git".into()),
            cx.executor(),
        )?);
        Ok(Self {
            _directory: directory,
            main,
            worktrees,
            handle,
        })
    }

    async fn project(&self) -> Result<Project> {
        let mut access = grant(PROJECT);
        access.rights.edit = true;
        access.rights.terminal = true;
        Project::new(access)?
            .with_repository(self.handle.clone(), &self.worktrees)
            .await
    }
}

struct WriteTestFile;

impl ToolExecutor for WriteTestFile {
    fn execute<'a>(
        &'a self,
        call: ToolCall<'a>,
        _: &'a AsyncApp,
    ) -> LocalBoxFuture<'a, ToolResult> {
        Box::pin(async move {
            if let (Some(checkout), Tool::WriteFile { path, content }) = (call.checkout, call.tool)
                && path == "index.txt"
            {
                return match fs::write(checkout.path.join("index.txt"), content) {
                    Ok(()) => ToolResult::Success("Wrote the index".to_owned()),
                    Err(_) => ToolResult::Unknown,
                };
            }
            ToolResult::Failed("Unexpected tool invocation".to_owned())
        })
    }
}

#[gpui::test]
async fn tasks_start_on_distinct_branches_at_the_recorded_commit(cx: &mut TestAppContext) {
    isolated_edits(cx)
        .await
        .expect("Run worktree isolation checks");
}

async fn isolated_edits(cx: &mut TestAppContext) -> Result<()> {
    let repo = Repository::new(cx).await?;
    // The feature branch in Zed Personal is itself called "orchestrator".
    git(&repo.main, &["branch", "orchestrator"]).await?;
    assert!(repo.project().await.is_err());
    repo.handle.set_trusted(true);
    assert!(
        Project::new(grant(PROJECT))?
            .with_repository(repo.handle.clone(), &repo.main)
            .await
            .is_err()
    );
    let directory = tempdir()?;
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(repo.project().await?)?;
    let base = git(&repo.main, &["rev-parse", "HEAD"]).await?;
    let root = submit(&mut engine, "Edit two copies")?;
    let coordinator = next(&mut engine)?;
    respond(&mut engine, coordinator, plan(&[Kind::Code, Kind::Test]))?;
    git(&repo.main, &["commit", "--allow-empty", "-m", "Later"]).await?;
    let first = next(&mut engine)?;
    let second = next(&mut engine)?;
    let checkout = first.task.checkout.clone().context("First checkout")?;
    let other = second.task.checkout.clone().context("Second checkout")?;
    assert_ne!(checkout.path, other.path);
    assert_ne!(checkout.branch, other.branch);
    assert_eq!(checkout.base, base);
    let id = first.task.id;
    let second_id = second.task.id;
    let app = cx.to_async();
    let (left, right) = futures::join!(first.run(&NoTools, &app), second.run(&NoTools, &app));
    engine.finish(left)?;
    engine.finish(right)?;
    for task in [id, second_id] {
        assert_eq!(engine.task(PROJECT, task)?.state, State::Queued);
    }
    for tree in [&checkout, &other] {
        assert_eq!(
            git(&tree.path, &["branch", "--show-current"]).await?,
            tree.branch
        );
        assert_eq!(git(&tree.path, &["rev-parse", "HEAD"]).await?, base);
    }
    drop(engine);
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(repo.project().await?)?;
    assert_eq!(engine.task(PROJECT, id)?.checkout.as_ref(), Some(&checkout));
    let edit = next(&mut engine)?;
    assert_eq!(edit.task.step, Step::Model);
    assert_eq!(edit.task.id, id);
    let test = next(&mut engine)?;
    assert_eq!(test.task.id, second_id);
    respond(
        &mut engine,
        edit,
        Reply::Tool {
            tool: Tool::WriteFile {
                path: "index.txt".to_owned(),
                content: "Updated index".to_owned(),
            },
        },
    )?;
    let write = next(&mut engine)?;
    engine.finish(write.run(&WriteTestFile, &app).await)?;
    assert_eq!(
        fs::read_to_string(checkout.path.join("index.txt"))?,
        "Updated index"
    );
    assert!(!other.path.join("index.txt").exists());
    assert!(!repo.main.join("index.txt").exists());
    assert_eq!(git(&repo.main, &["branch", "--show-current"]).await?, "dev");
    assert_eq!(
        git(&repo.main, &["rev-parse", "refs/heads/orchestrator"]).await?,
        base
    );
    let finish = next(&mut engine)?;
    respond(&mut engine, finish, done("Index updated"))?;
    respond(&mut engine, test, done("Finished testing"))?;
    let tasks = engine.tasks(PROJECT, root)?;
    assert_eq!(
        tasks.first().map(|task| task.group),
        Some(Group::ReadyForReview)
    );
    engine.mark_reviewed(PROJECT, id)?;
    assert!(
        engine
            .tasks(PROJECT, root)?
            .iter()
            .all(|task| task.group == Group::Done)
    );
    Ok(())
}

#[gpui::test]
async fn destructive_actions_are_stopped_before_the_tool_runs(cx: &mut TestAppContext) {
    protected_actions(cx)
        .await
        .expect("Require explicit decisions");
}

async fn protected_actions(cx: &mut TestAppContext) -> Result<()> {
    let repo = Repository::new(cx).await?;
    repo.handle.set_trusted(true);
    let directory = tempdir()?;
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(repo.project().await?)?;
    let root = submit(&mut engine, "Review actions")?;
    let coordinator = next(&mut engine)?;
    respond(&mut engine, coordinator, plan(&[Kind::Code]))?;
    let checkout = next(&mut engine)?;
    let id = checkout.task.id;
    engine.finish(checkout.run(&NoTools, &cx.to_async()).await)?;
    for tool in [
        Tool::DeleteFile {
            path: "draft.txt".to_owned(),
        },
        Tool::RunCommand {
            command: "cargo test".to_owned(),
        },
        Tool::PushToGitHub,
        Tool::Merge { pull_request: 1 },
    ] {
        let job = next(&mut engine)?;
        respond(&mut engine, job, Reply::Tool { tool: tool.clone() })?;
        assert!(engine.claim()?.is_none());
        let request = question(&engine, id)?;
        if let Tool::RunCommand { command } = &tool {
            let progress = engine.progress(&engine.project(PROJECT)?.share, root)?;
            let prompt = progress.question.context("Command approval")?.title;
            assert!(prompt.contains(command));
            let branch = engine
                .task(PROJECT, id)?
                .checkout
                .context("Task checkout")?
                .branch;
            assert!(prompt.contains(&branch));
            assert!(
                engine
                    .tasks(PROJECT, root)?
                    .iter()
                    .all(|task| !task.detail.contains(command))
            );
        }
        assert_eq!(
            engine.tasks(PROJECT, root)?.first().map(|task| task.group),
            Some(Group::NeedsInput)
        );
        let limited = grant(PROJECT);
        assert!(engine.progress(&limited, id).is_err());
        engine.answer(PROJECT, id, request, Answer::AllowOnce)?;
        let approved = next(&mut engine)?;
        assert_eq!(approved.task.step, Step::Tool(tool));
        assert!(approved.approved);
        engine.finish(Completion {
            id,
            attempt: approved.attempt,
            outcome: Outcome::Observed("Simulated success".to_owned()),
            usage: None,
        })?;
    }
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::PushToGitHub,
        },
    )?;
    assert!(engine.claim()?.is_none());
    engine.answer(PROJECT, id, question(&engine, id)?, Answer::Decline)?;
    assert_eq!(engine.task(PROJECT, id)?.state, State::Failed);
    assert!(engine.claim()?.is_none());
    Ok(())
}

#[gpui::test]
async fn changing_the_checked_out_branch_stops_the_tool(cx: &mut TestAppContext) {
    changed_branch(cx).await.expect("Stop on a branch change");
}

async fn changed_branch(cx: &mut TestAppContext) -> Result<()> {
    let repo = Repository::new(cx).await?;
    repo.handle.set_trusted(true);
    let directory = tempdir()?;
    let mut engine = Engine::open(directory.path(), LOCAL.to_owned().into())?;
    engine.attach(repo.project().await?)?;
    submit(&mut engine, "Isolated edit")?;
    let job = next(&mut engine)?;
    respond(&mut engine, job, plan(&[Kind::Code]))?;
    let checkout = next(&mut engine)?;
    let id = checkout.task.id;
    let path = checkout.task.checkout.clone().context("Checkout")?.path;
    engine.finish(checkout.run(&NoTools, &cx.to_async()).await)?;
    let job = next(&mut engine)?;
    respond(
        &mut engine,
        job,
        Reply::Tool {
            tool: Tool::WriteFile {
                path: "index.txt".to_owned(),
                content: "Change".to_owned(),
            },
        },
    )?;
    git(&path, &["switch", "-c", "another-branch"]).await?;
    let job = next(&mut engine)?;
    engine.finish(job.run(&WriteTestFile, &cx.to_async()).await)?;
    assert_eq!(engine.task(PROJECT, id)?.state, State::Failed);
    assert!(!path.join("index.txt").exists());
    Ok(())
}
