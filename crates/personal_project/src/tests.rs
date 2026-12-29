use std::{path::Path, sync::Arc, time::Duration};

use collections::HashSet;
use fs::{FakeFs, Fs};
use futures::channel::oneshot;
use gpui::{Entity, TestAppContext};
use personal_network::{Phase, Problem, Query, Response, Rights};
use project::{
    Project,
    trusted_worktrees::{self, PathTrust, TrustedWorktrees},
};
use serde_json::json;
use settings::SettingsStore;
use uuid::Uuid;

use crate::{PersonalProject, TerminalUpdated};

fn initialize(cx: &mut TestAppContext) {
    cx.update(|cx| {
        let settings = SettingsStore::test(cx);
        cx.set_global(settings);
        release_channel::init(semver::Version::new(0, 0, 0), cx);
        trusted_worktrees::init(Default::default(), cx);
        cx.set_global(terminal::HeadlessTerminal(true));
    });
}

async fn host_project(
    fs: Arc<FakeFs>,
    root: &Path,
    cx: &mut TestAppContext,
) -> Entity<PersonalProject> {
    let project = Project::test_with_worktree_trust(fs, [root], cx).await;
    cx.run_until_parked();
    cx.update(|cx| PersonalProject::new(project, cx))
        .expect("local test project")
}

fn trust(host: &Entity<PersonalProject>, cx: &mut TestAppContext) {
    host.update(cx, |host, cx| {
        let roots: HashSet<_> = host
            .folders
            .iter()
            .map(|(id, _)| PathTrust::Worktree(*id))
            .collect();
        let store = host.project.read(cx).worktree_store();
        TrustedWorktrees::try_get_global(cx)
            .expect("initialized trust store")
            .update(cx, |trust, cx| {
                trust.trust(&store, roots, cx);
            });
    });
    cx.run_until_parked();
}

fn rights() -> Rights {
    Rights {
        edit: true,
        terminal: true,
        ..Default::default()
    }
}

fn root() -> &'static Path {
    Path::new(if cfg!(windows) {
        "C:/project"
    } else {
        "/project"
    })
}

async fn read(host: &Entity<PersonalProject>, path: &str, cx: &mut TestAppContext) -> Response {
    host.update(cx, |host, cx| {
        host.query(
            Query::Document {
                path: path.into(),
                known_version: None,
            },
            cx,
        )
    })
    .await
}

#[test]
fn terminal_output_keeps_the_latest_complete_characters() {
    use crate::terminals::bounded_output;
    let small = "first\nsecond\n";
    assert_eq!(bounded_output(small.to_owned()), small);
    let output = bounded_output(format!("{}finished", "🙂".repeat(300_000)));
    assert!(output.len() <= 1024 * 1024);
    assert!(output.starts_with("[Earlier output omitted."));
    assert!(output.ends_with("🙂finished"));
}

#[gpui::test]
async fn exposes_only_project_files(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(
        root(),
        json!({
            "src": { "file.txt": "original" },
            ".env": "private",
            ".zed": { "tasks.json": "[]" },
            ".gitignore": "ignored.txt\n",
            "ignored.txt": "ignored"
        }),
    )
    .await;
    let outside = root().with_file_name("outside");
    fs.insert_tree(&outside, json!({ "file.txt": "outside" }))
        .await;
    fs.insert_symlink(root().join("link"), outside.clone())
        .await;
    fs.insert_symlink(root().join("file-link"), outside.join("file.txt"))
        .await;
    let host = host_project(fs.clone(), root(), cx).await;
    let files = host
        .update(cx, |host, cx| {
            host.query(
                Query::Files {
                    search: String::new(),
                },
                cx,
            )
        })
        .await;
    assert!(matches!(files, Response::Entries(entries)
        if entries == [("src/file.txt".to_owned(), "src/file.txt".to_owned())]));
    for path in [
        "",
        "../outside/file.txt",
        "/outside/file.txt",
        "C:/outside/file.txt",
        r"src\file.txt",
        "src//file.txt",
        "src/./file.txt",
        "src/file.txt:stream",
        "src",
        "missing.txt",
        ".env",
        ".zed/tasks.json",
        "ignored.txt",
        "link/file.txt",
        "file-link",
    ] {
        assert!(
            matches!(read(&host, path, cx).await, Response::Error(_)),
            "{path}"
        );
    }
    assert!(
        matches!(read(&host, "src/file.txt", cx).await, Response::Document { text, .. } if text == "original")
    );
    fs.pause_events();
    fs.insert_symlink(root().join("src"), outside).await;
    assert!(matches!(
        read(&host, "src/file.txt", cx).await,
        Response::Error(_)
    ));
    fs.unpause_events_and_flush();
}

#[gpui::test]
async fn rejects_untrusted_or_unapproved_commands(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({"file.txt": "original"}))
        .await;
    let host = host_project(fs.clone(), root(), cx).await;
    let start = |rights, approved, cx: &mut TestAppContext| {
        host.update(cx, |host, cx| {
            host.start_terminal(Uuid::new_v4(), "echo denied".into(), rights, approved, cx)
        })
    };
    assert_eq!(start(rights(), true, cx), Err(Problem::Denied));
    let version = match read(&host, "file.txt", cx).await {
        Response::Document { version, .. } => version,
        _ => panic!("missing test document"),
    };
    let edit = |rights, cx: &mut TestAppContext| {
        host.update(cx, |host, cx| {
            host.edit(
                Uuid::new_v4(),
                "file.txt".into(),
                version.clone(),
                "changed".into(),
                rights,
                cx,
            )
        })
    };
    assert_eq!(edit(rights(), cx).await.phase, Phase::Failed);
    trust(&host, cx);
    assert_eq!(edit(Rights::default(), cx).await.phase, Phase::Failed);
    assert_eq!(start(Rights::default(), true, cx), Err(Problem::Denied));
    assert_eq!(start(rights(), false, cx), Err(Problem::Denied));
    assert!(host.read_with(cx, |host, _| host.terminals.is_empty()));
    assert_eq!(
        fs.load(&root().join("file.txt")).await.expect("test file"),
        "original"
    );
}

mod documents;

#[gpui::test]
async fn cancelling_a_queued_terminal_does_not_launch_it(cx: &mut TestAppContext) {
    initialize(cx);
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(root(), json!({"file.txt": "saved"})).await;
    let host = host_project(fs, root(), cx).await;
    trust(&host, cx);
    let id = Uuid::new_v4();
    host.update(cx, |host, cx| {
        host.start_terminal(id, "echo should-not-run".into(), rights(), true, cx)
            .expect("queue task");
        host.stop_terminal(id, cx).expect("cancel task");
    });
    let outcome = host
        .read_with(cx, |host, cx| host.wait_terminal(id, cx))
        .await;
    assert_eq!(outcome.phase, Phase::Interrupted);
    assert!(host.read_with(cx, |host, _| host.terminal(id).is_none()));
}

#[gpui::test]
async fn terminal_survives_disconnect(cx: &mut TestAppContext) {
    terminal_probe(cx, Duration::ZERO, false).await;
}

#[gpui::test]
async fn laptop_can_stop_a_running_terminal(cx: &mut TestAppContext) {
    terminal_probe(cx, Duration::ZERO, true).await;
}

#[gpui::test]
#[ignore = "Runs an isolated real terminal process for at least 15 minutes without a desktop listener"]
async fn terminal_survives_fifteen_minutes(cx: &mut TestAppContext) {
    terminal_probe(cx, Duration::from_secs(900), false).await;
}

async fn terminal_probe(cx: &mut TestAppContext, offline: Duration, stop: bool) {
    initialize(cx);
    let directory = tempfile::tempdir().expect("isolated working directory");
    let fs = FakeFs::new(cx.executor());
    fs.insert_tree(directory.path(), json!({"fixture.txt": "sample"}))
        .await;
    let host = host_project(fs, directory.path(), cx).await;
    trust(&host, cx);
    cx.executor().allow_parking();

    #[cfg(windows)]
    let command = format!(
        "Write-Output before; for ($i=0; $i -lt 600 -and !(Test-Path desktop-closed); $i++) {{ Start-Sleep -Milliseconds 25 }}; if (!(Test-Path desktop-closed)) {{ exit 1 }}; Start-Sleep -Seconds {}; Write-Output after",
        offline.as_secs()
    );
    #[cfg(not(windows))]
    let command = format!(
        "echo before; i=0; while [ ! -f desktop-closed ] && [ $i -lt 600 ]; do sleep 0.025; i=$((i+1)); done; test -f desktop-closed || exit 1; sleep {}; echo after",
        offline.as_secs()
    );
    let id = Uuid::new_v4();
    let (sender, receiver) = oneshot::channel();
    let mut sender = Some(sender);
    let desktop = cx.update(|cx| {
        cx.subscribe(&host, move |host, event: &TerminalUpdated, cx| {
            if event.id == id
                && let Some(progress) = host.read(cx).terminal_progress(id, cx)
                && (!progress.phase.active() || progress.text.contains("before"))
                && let Some(sender) = sender.take()
            {
                assert!(sender.send(progress).is_ok());
            }
        })
    });
    host.update(cx, |host, cx| {
        host.start_terminal(id, command.clone(), rights(), true, cx)
    })
    .expect("approved terminal");
    let desktop_waiter = host.read_with(cx, |host, cx| host.wait_terminal(id, cx));
    let started = receiver.await.expect("terminal event");
    assert_eq!(started.phase, Phase::Running);
    assert!(started.text.contains("before"));
    drop(desktop);
    drop(desktop_waiter);

    let disconnected = std::time::Instant::now();
    if stop {
        host.update(cx, |host, cx| host.stop_terminal(id, cx))
            .expect("stop on laptop");
    } else {
        std::fs::write(directory.path().join("desktop-closed"), [])
            .expect("release process after disconnect");
    }
    let finished = host
        .read_with(cx, |host, cx| host.wait_terminal(id, cx))
        .await;
    assert!(disconnected.elapsed() >= offline);
    assert_eq!(
        finished.phase,
        if stop {
            Phase::Interrupted
        } else {
            Phase::Complete
        }
    );
    assert!(finished.text.contains("before"));
    assert_eq!(finished.text.contains("after"), !stop);
    let replay = host
        .read_with(cx, |host, cx| host.terminal_progress(id, cx))
        .expect("reconnect");
    assert!(replay == finished);
    assert!(
        host.read_with(cx, |host, cx| host.wait_terminal(id, cx))
            .await
            == finished
    );
    assert_eq!(
        host.update(cx, |host, cx| host.start_terminal(
            id,
            command,
            rights(),
            true,
            cx
        )),
        Err(Problem::IdConflict)
    );
}
