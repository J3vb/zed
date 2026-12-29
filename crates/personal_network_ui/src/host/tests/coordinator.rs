use anyhow::Context as _;
use futures::FutureExt as _;
use language_model::{LanguageModelCompletionEvent, TokenUsage};
use personal_network::coordinator::{
    Choice, MessageType, Operation, PromptKind, Report, Section, View,
};
use personal_orchestrator_host::Host;

use super::*;
use crate::{Mode, coordinator};

impl Fixture {
    fn wait_for<T: 'static>(&self, task: Task<Result<T>>, cx: &mut TestAppContext) -> Result<T> {
        let mut task = std::pin::pin!(task);
        let mut result = None;
        self.until(cx, |_, _| {
            result = task.as_mut().now_or_never();
            result.is_some()
        });
        result.context("Missing coordinator response")?
    }

    fn view(
        &self,
        entry: &coordinator::Entry,
        view: View,
        cx: &mut TestAppContext,
    ) -> Result<Report> {
        let request = cx.update(|cx| entry.read(view, cx));
        self.wait_for(request, cx)
    }
}

#[gpui::test]
async fn coordinator_keeps_its_chat_after_a_cold_desktop_reconnect(cx: &mut TestAppContext) {
    reconnect(cx).await.expect("Shared coordinator");
}

async fn reconnect(cx: &mut TestAppContext) -> Result<()> {
    let fixture = Fixture::new(cx).await?;
    let provider = cx.update(Host::test_model);
    let model = provider.model("fake");
    fixture
        .state
        .update(cx, |state, _| state.preferences.mode = Mode::Client);
    fixture.connect(cx);
    let entry = cx
        .update(|cx| coordinator::projects(cx))
        .pop()
        .context("Shared project")?;
    assert!(entry.remote && entry.connected);
    let operation = Operation::Start {
        text: "Check the catalogue".into(),
    };
    let command = Uuid::new_v4();
    let send = cx.update(|cx| entry.send(command, operation.clone(), cx));
    fixture.wait_for(send, cx)?;
    cx.run_until_parked();
    assert_eq!(provider.pending_completions().len(), 1);
    let reply = |response: serde_json::Value| {
        provider.send_last_event(
            &model,
            LanguageModelCompletionEvent::UsageUpdate(TokenUsage {
                input_tokens: 12,
                output_tokens: 8,
                cache_read_input_tokens: 3,
                cache_creation_input_tokens: 2,
            }),
        );
        provider.send_last_text(&model, response.to_string());
        provider.end_last(&model);
    };
    let request = provider
        .pending_completions_for(&model)
        .pop()
        .context("Coordinator request")?;
    fixture.state.update(cx, |state, _| {
        state.desktop.disconnect(Some(&fixture.client_log))
    })?;
    fixture.until(cx, |host, _| {
        !host.server.connected(&fixture.identity.device_id())
    });
    fixture
        .state
        .update(cx, |state, _| state.desktop = Desktop::default());
    cx.executor().advance_clock(Duration::from_secs(16 * 60));
    cx.run_until_parked();
    assert!(!provider.is_stream_closed(&model, &request));
    reply(
        json!({"type":"split","tasks":[{"title":"Imports","kind":"research","prompt":"Check book import"}]}),
    );
    cx.run_until_parked();
    let child = provider
        .pending_completions_for(&model)
        .pop()
        .context("Task request")?;
    assert_ne!(child.thread_id, request.thread_id);
    reply(json!({"type":"ask","text":"Which format?"}));
    cx.run_until_parked();
    assert!(provider.pending_completions().is_empty());
    assert!(cx.update(|cx| entry.read(View::Summary, cx)).await.is_err());
    fixture.connect(cx);
    let replay = cx.update(|cx| entry.send(command, operation, cx));
    fixture.wait_for(replay, cx)?;
    assert!(provider.pending_completions().is_empty());
    let Report::Chat(project) = fixture.view(
        &entry,
        View::Chat {
            task: None,
            before: None,
            pages: Default::default(),
        },
        cx,
    )?
    else {
        anyhow::bail!("Expected a project chat");
    };
    assert_eq!(project.tasks.len(), 1);
    let row = project.tasks.first().context("Task row")?;
    assert!(row.local_only);
    assert_eq!(row.section, Section::NeedsInput);
    assert_eq!(project.occupied, 0);
    let task = row.id;
    let prompt = project.prompts.first().context("Task question")?;
    assert_eq!(prompt.kind, PromptKind::Input);
    assert_eq!(prompt.text, "Which format?");
    let answer = Operation::Answer {
        task,
        question: prompt.id,
        choice: Choice::Text("CSV".into()),
    };
    let send = cx.update(|cx| entry.send(Uuid::new_v4(), answer.clone(), cx));
    fixture.wait_for(send, cx)?;
    let duplicate = cx.update(|cx| entry.send(Uuid::new_v4(), answer, cx));
    assert!(fixture.wait_for(duplicate, cx).is_err());
    assert_eq!(provider.pending_completions().len(), 1);
    assert_eq!(
        provider
            .pending_completions_for(&model)
            .pop()
            .context("Resumed task")?
            .thread_id,
        child.thread_id
    );
    reply(json!({"type":"complete","text":"CSV import OK"}));
    cx.run_until_parked();
    assert_eq!(
        provider
            .pending_completions_for(&model)
            .pop()
            .context("Project summary")?
            .thread_id,
        request.thread_id
    );
    reply(json!({"type":"complete","text":"Import verified"}));
    cx.run_until_parked();
    let Report::Chat(chat) = fixture.view(
        &entry,
        View::Chat {
            task: Some(task),
            before: None,
            pages: Default::default(),
        },
        cx,
    )?
    else {
        anyhow::bail!("Expected a task chat");
    };
    assert!(chat.prompts.is_empty());
    assert!(
        chat.lines
            .iter()
            .any(|line| line.kind == MessageType::Answer && line.text == "CSV")
    );
    assert_eq!(
        chat.tasks.first().context("Completed task")?.section,
        Section::Done
    );
    let Report::Usage(usage) = fixture.view(
        &entry,
        View::Usage {
            from: 0,
            until: i64::MAX as u64,
        },
        cx,
    )?
    else {
        anyhow::bail!("Expected task counters");
    };
    assert_eq!(usage.completed, 1);
    assert_eq!(usage.local.tasks, 1);
    assert_eq!(usage.local.calls, 4);
    assert_eq!(
        (
            usage.local.input,
            usage.local.output,
            usage.local.cache_read,
            usage.local.cache_write
        ),
        (48, 32, 12, 8)
    );
    let report = serde_json::to_string(&usage)?;
    assert!(!report.contains("catalogue") && !report.contains("CSV"));
    assert!(cx.update(|cx| Host::active(cx)).is_empty());
    Ok(())
}

#[gpui::test]
async fn a_desktop_code_task_only_changes_its_own_real_git_worktree(cx: &mut TestAppContext) {
    worktree_test(cx).await.expect("Worktree on the laptop");
}

async fn worktree_test(cx: &mut TestAppContext) -> Result<()> {
    use personal_network::coordinator::TaskKind;
    use std::fs;

    let repository = tempdir()?;
    let root = repository.path();
    cx.executor().allow_parking();
    let git = async |arguments: &[&str]| -> Result<String> {
        let result = util::command::new_command("git")
            .current_dir(root)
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
            .args(arguments)
            .output()
            .await?;
        anyhow::ensure!(result.status.success(), "Temporary Git fixture failed");
        Ok(String::from_utf8(result.stdout)?.trim().to_owned())
    };
    git(&["init", "--template=", "-b", "dev"]).await?;
    git(&["config", "--local", "core.hooksPath", ".git/disabled-hooks"]).await?;
    fs::write(root.join("main.txt"), "before")?;
    git(&["add", "main.txt"]).await?;
    git(&["commit", "-m", "Test base"]).await?;
    let fixture = Fixture::with_project(root, false, cx).await?;
    let provider = cx.update(Host::test_model);
    let model = provider.model("fake");
    fixture
        .state
        .update(cx, |state, _| state.preferences.mode = Mode::Client);
    fixture.connect(cx);
    let entry = cx
        .update(|cx| coordinator::projects(cx))
        .pop()
        .context("Shared project")?;
    let submit = cx.update(|cx| {
        entry.send(
            Uuid::new_v4(),
            Operation::NewTask {
                kind: TaskKind::Code,
                text: "Update main.txt".into(),
            },
            cx,
        )
    });
    fixture.wait_for(submit, cx)?;
    let reply = |value: serde_json::Value| {
        provider.send_last_text(&model, value.to_string());
        provider.end_last(&model);
    };
    let pending = |cx: &mut TestAppContext| {
        fixture.until(cx, |_, _| !provider.pending_completions().is_empty());
    };
    pending(cx);
    let board = |cx: &mut TestAppContext| -> Result<_> {
        let Report::Chat(board) = fixture.view(
            &entry,
            View::Chat {
                task: None,
                before: None,
                pages: Default::default(),
            },
            cx,
        )?
        else {
            anyhow::bail!("Expected a project chat")
        };
        Ok(board)
    };
    let snapshot = board(cx)?;
    let task = snapshot.tasks.first().context("Task")?;
    let branch = format!("orchestrator-{}", task.id.simple());
    assert_eq!(task.branch.as_deref(), Some(branch.as_str()));
    assert_eq!(
        task.directory,
        Some(format!("worktrees/{}", task.id.simple()))
    );
    let file = fixture
        ._directory
        .path()
        .join("orchestrator")
        .join("worktrees")
        .join(task.id.simple().to_string())
        .join("main.txt");
    assert_eq!(fs::read_to_string(&file)?, "before");
    reply(json!({"type":"tool","tool":{"name":"write_file","path":"main.txt","content":"after"}}));
    pending(cx);
    assert_eq!(fs::read_to_string(&file)?, "after");
    assert_eq!(fs::read_to_string(root.join("main.txt"))?, "before");
    assert_eq!(git(&["status", "--porcelain"]).await?, "");
    reply(json!({"type":"tool","tool":{"name":"delete_file","path":"main.txt"}}));
    cx.run_until_parked();
    let snapshot = board(cx)?;
    let prompt = snapshot.prompts.first().context("Deletion needs consent")?;
    assert_eq!(prompt.kind, PromptKind::Permission);
    assert!(prompt.text.contains("Delete main.txt"));
    assert_eq!(fs::read_to_string(&file)?, "after");
    let approve = cx.update(|cx| {
        entry.send(
            Uuid::new_v4(),
            Operation::Answer {
                task: task.id,
                question: prompt.id,
                choice: Choice::AllowOnce,
            },
            cx,
        )
    });
    fixture.wait_for(approve, cx)?;
    pending(cx);
    assert!(!file.try_exists()?);
    reply(json!({"type":"complete","text":"Deleted main.txt in the isolated worktree"}));
    pending(cx);
    reply(json!({"type":"complete","text":"Ready for review"}));
    cx.run_until_parked();
    let snapshot = board(cx)?;
    assert_eq!(
        snapshot.tasks.first().context("Review")?.section,
        Section::ReadyForReview
    );
    let review =
        cx.update(|cx| entry.send(Uuid::new_v4(), Operation::Reviewed { task: task.id }, cx));
    fixture.wait_for(review, cx)?;
    assert_eq!(
        board(cx)?.tasks.first().context("Done")?.section,
        Section::Done
    );
    assert_eq!(git(&["branch", "--show-current"]).await?, "dev");
    assert_eq!(fs::read_to_string(root.join("main.txt"))?, "before");
    fs::write(root.join("main.txt"), "next revision")?;
    git(&["commit", "-am", "Advance the base"]).await?;
    let submit = cx.update(|cx| {
        entry.send(
            Uuid::new_v4(),
            Operation::NewTask {
                kind: TaskKind::Code,
                text: "Read the latest revision".into(),
            },
            cx,
        )
    });
    fixture.wait_for(submit, cx)?;
    pending(cx);
    let second = board(cx)?
        .tasks
        .into_iter()
        .find(|row| row.id != task.id)
        .context("Second checkout")?;
    let updated = fixture
        ._directory
        .path()
        .join("orchestrator")
        .join("worktrees")
        .join(second.id.simple().to_string())
        .join("main.txt");
    assert_eq!(fs::read_to_string(&updated)?, "next revision");
    assert!(!file.try_exists()?);
    cx.update(|cx| cx.set_global(terminal::HeadlessTerminal(true)));
    let command = if cfg!(windows) {
        "Set-Content -LiteralPath checked.txt -Value (Get-Content -LiteralPath main.txt)"
    } else {
        "cat main.txt > checked.txt"
    };
    reply(json!({"type":"tool","tool":{"name":"run_command","command":command}}));
    cx.run_until_parked();
    let snapshot = board(cx)?;
    let prompt = snapshot.prompts.first().context("Review the command")?;
    assert_eq!(prompt.kind, PromptKind::OnLaptop);
    assert!(!prompt.can_always_allow);
    let answer = Operation::Answer {
        task: second.id,
        question: prompt.id,
        choice: Choice::AllowOnce,
    };
    let remote = cx.update(|cx| entry.send(Uuid::new_v4(), answer.clone(), cx));
    assert!(fixture.wait_for(remote, cx).is_err());
    assert!(
        cx.update(|cx| Host::always(&entry.id, second.id, prompt.id, cx))
            .await
            .is_err()
    );
    let Report::Chat(laptop) = cx
        .update(|cx| {
            Host::report(
                Some(entry.id.clone()),
                View::Chat {
                    task: Some(second.id),
                    before: None,
                    pages: Default::default(),
                },
                false,
                cx,
            )
        })
        .await?
    else {
        anyhow::bail!("Expected a local task chat")
    };
    let local = laptop.prompts.first().context("Laptop approval")?;
    assert_eq!(local.kind, PromptKind::Permission);
    assert!(!local.can_always_allow);
    assert!(local.text.contains(command));
    let task_path = laptop
        .tasks
        .iter()
        .find(|row| row.id == second.id)
        .and_then(|row| row.directory.as_deref())
        .context("Absolute worktree path")?;
    let worktree = Path::new(task_path);
    let checked = worktree.join("checked.txt");
    assert!(!checked.try_exists()?);
    fixture
        .project
        .read_with(cx, |project, _| project.fs().as_fake())
        .insert_tree(worktree, json!({"main.txt": "next revision"}))
        .await;
    let files = fixture
        .state
        .read_with(cx, |state, _| {
            Some(state.hosting.as_ref()?.projects.get("one")?.files.clone())
        })
        .context("Laptop project")?;
    // A cold PowerShell startup runs on the OS clock, outside GPUI's virtual clock.
    let (sender, finished) = futures::channel::oneshot::channel();
    let mut sender = Some(sender);
    let subscription = cx.update(|cx| {
        cx.subscribe(
            &files,
            move |files, event: &personal_project::TerminalUpdated, cx| {
                if let Some(progress) = files.read(cx).terminal_progress(event.id, cx)
                    && !progress.phase.active()
                    && let Some(sender) = sender.take()
                {
                    assert!(sender.send(progress).is_ok());
                }
            },
        )
    });
    cx.update(|cx| Host::operate(&entry.id, Uuid::new_v4(), answer, false, cx))
        .await?;
    let result = finished.await.context("Waiting for the task terminal")?;
    drop(subscription);
    assert_eq!(result.phase, Phase::Complete, "{}", result.text);
    pending(cx);
    assert_eq!(fs::read_to_string(checked)?.trim(), "next revision");
    assert!(!root.join("checked.txt").try_exists()?);
    reply(json!({"type":"complete","text":"Read the new base"}));
    pending(cx);
    reply(json!({"type":"complete","text":"Done"}));
    cx.run_until_parked();
    Ok(())
}
