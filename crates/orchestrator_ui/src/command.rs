//! Runs the commands that the person wrote in Task setup.

use std::{path::PathBuf, time::Duration};

use acp_thread::SandboxWrap;
use anyhow::{Context as _, Result, anyhow};
use futures::{FutureExt as _, channel::oneshot, select_biased};
use gpui::{AppContext as _, AsyncApp, Entity};
use project::Project;
use task::{Shell, SpawnInTerminal};
use util::shell_builder::ShellBuilder;

/// A command that waits for something that never comes may not keep a task for ever.
const LONGEST: Duration = Duration::from_secs(30 * 60);
/// Enough for what went wrong, and not too much for a small model.
const OUTPUT_LINES: usize = 80;
const OUTPUT_BYTES: usize = 8 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Ran {
    pub passed: bool,
    pub seconds: u64,
    /// The last lines.
    pub output: String,
}

/// The command stops when this future is dropped.
pub(crate) async fn run(
    project: Entity<Project>,
    folder: PathBuf,
    command: String,
    shell: String,
    mut sandbox: Option<SandboxWrap>,
    cx: &mut AsyncApp,
) -> Result<Ran> {
    if let Some(sandbox) = sandbox.clone() {
        cx.background_spawn(async move { sandbox.can_create_sandbox() })
            .await
            .map_err(|error| {
                anyhow!(
                    "Zed can only run this in its sandbox, and that does not work on this PC: {}",
                    error.user_facing_message()
                )
            })?;
    }
    let environment = project.update(cx, |project, cx| {
        project.environment().update(cx, |environment, cx| {
            environment.directory_environment(folder.as_path().into(), cx)
        })
    });
    let mut environment = environment.await.unwrap_or_default();
    acp_thread::disable_pagers_through_env(&mut environment);
    // Test tools that keep watching the files in a terminal do not do that here.
    environment.insert("CI".into(), "true".into());

    // The sandboxes of Linux and Windows have a temporary folder of their own.
    let temporary_folder = match &mut sandbox {
        Some(sandbox) if cfg!(target_os = "macos") => {
            let temporary_folder = tempfile::tempdir()?;
            let path = temporary_folder.path().canonicalize()?;
            for name in ["TMPDIR", "TMP", "TEMP"] {
                environment.insert(name.into(), path.to_string_lossy().into_owned());
            }
            sandbox.writable_paths.push(path);
            Some(temporary_folder)
        }
        _ => None,
    };

    let mut builder = ShellBuilder::new(&Shell::Program(shell), cfg!(windows));
    if sandbox.is_some() && cfg!(any(target_os = "linux", target_os = "windows")) {
        builder = builder.non_interactive();
    }
    let (program, arguments) = builder
        .redirect_stdin_to_dev_null()
        .build(Some(command), &[]);
    let (program, arguments, environment, sandbox) = cx
        .background_spawn(acp_thread::prepare_sandbox_wrap(
            program,
            arguments,
            Some(folder.clone()),
            sandbox,
            environment,
        ))
        .await?;
    let started = cx.background_executor().now();
    let terminal = project
        .update(cx, |project, cx| {
            project.create_terminal_task(
                SpawnInTerminal {
                    command: Some(program),
                    args: arguments,
                    cwd: Some(folder),
                    env: environment,
                    ..SpawnInTerminal::default()
                },
                cx,
            )
        })
        .await?;
    let (_stop_when_dropped, dropped) = oneshot::channel::<()>();
    cx.spawn({
        let terminal = terminal.clone();
        async move |cx| {
            dropped.await.ok();
            terminal.update(cx, |terminal, _| terminal.kill_active_task());
            drop((sandbox, temporary_folder));
        }
    })
    .detach();

    let mut ending = terminal
        .update(cx, |terminal, cx| terminal.wait_for_completed_task(cx))
        .fuse();
    let mut too_long = cx.background_executor().timer(LONGEST).fuse();
    let (passed, is_too_long) = select_biased! {
        status = ending => (
            status.context("the command stopped without a result")?.success(),
            false,
        ),
        _ = too_long => (false, true),
    };
    let seconds = (cx.background_executor().now() - started).as_secs();
    let mut output = last_lines(&terminal.read_with(cx, |terminal, _| terminal.get_content()));
    if is_too_long {
        output.push_str("\nZed stopped this command, because it ran for 30 minutes.");
    }
    Ok(Ran {
        passed,
        seconds,
        output,
    })
}

fn last_lines(output: &str) -> String {
    let output = output.trim();
    let lines: Vec<&str> = output.lines().collect();
    let mut text = lines[lines.len().saturating_sub(OUTPUT_LINES)..]
        .iter()
        .map(|line| line.trim_end())
        .collect::<Vec<_>>()
        .join("\n");
    if text.len() > OUTPUT_BYTES {
        text = text.split_off(text.ceil_char_boundary(text.len() - OUTPUT_BYTES));
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_last_lines() {
        assert_eq!(last_lines("\n one  \n two \n\n"), "one\n two");
        let long: String = (0..200).map(|line| format!("{line}\n")).collect();
        assert!(last_lines(&long).starts_with("120\n"));
        assert_eq!(last_lines(&"é".repeat(OUTPUT_BYTES)).len(), OUTPUT_BYTES);
    }
}
