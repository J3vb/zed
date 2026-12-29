use futures::{FutureExt as _, future::Shared};
use gpui::{App, AsyncApp, Context, Entity, Subscription, Task, WeakEntity};
use personal_network::{Phase, Problem, Progress};
use task::{Shell, ShellBuilder, ShellKind, SpawnInTerminal, TaskId};
use terminal::{Event, TaskStatus, Terminal};
use uuid::Uuid;

use crate::{PersonalProject, TerminalUpdated, failed};

pub(super) struct TerminalTask {
    pub(super) terminal: Option<Entity<Terminal>>,
    pub(super) completion: Shared<Task<Progress>>,
    subscription: Option<Subscription>,
    result: Option<Progress>,
    stop_requested: bool,
}

impl TerminalTask {
    pub(super) fn finished(&self) -> bool {
        self.result.is_some()
    }

    pub(super) fn progress(&self, cx: &App) -> Progress {
        if let Some(result) = &self.result {
            return result.clone();
        }
        match &self.terminal {
            Some(terminal) => Progress::new(Phase::Running, output(terminal.read(cx))),
            None => Progress::new(Phase::Queued, ""),
        }
    }

    pub(super) fn stop(&mut self, cx: &mut App) {
        if self.result.is_some() {
            return;
        }
        if let Some(terminal) = &self.terminal {
            if terminal
                .read(cx)
                .task()
                .is_none_or(|task| task.status != TaskStatus::Running)
            {
                return;
            }
            terminal.update(cx, |terminal, _| terminal.kill_active_task());
        }
        self.stop_requested = true;
    }
}

impl PersonalProject {
    pub(super) fn launch_terminal(
        &mut self,
        id: Uuid,
        command: String,
        cx: &mut Context<Self>,
    ) -> Result<(), Problem> {
        let (_, root) = self.folders.first().ok_or(Problem::Denied)?;
        let root = root.clone();
        let fs = self.project.read(cx).fs().clone();
        let completion = cx
            .spawn(async move |host, cx| {
                let result = if fs
                    .canonicalize(&root)
                    .await
                    .is_ok_and(|path| path == root.as_ref())
                    && fs.is_dir(&root).await
                {
                    run(&host, id, command, cx).await
                } else {
                    failed(Problem::Denied)
                };
                if host
                    .update(cx, |host, cx| {
                        if let Some(task) = host.terminals.get_mut(&id) {
                            task.subscription.take();
                            task.result = Some(result.clone());
                            if let Some(terminal) = &task.terminal {
                                terminal.update(cx, |terminal, _| terminal.release_pty_resources());
                            }
                            cx.emit(TerminalUpdated { id });
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return Progress::new(
                        Phase::Unknown,
                        "The laptop closed this project. Check the task before retrying.",
                    );
                }
                result
            })
            .shared();

        self.terminals.insert(
            id,
            TerminalTask {
                terminal: None,
                completion,
                result: None,
                subscription: None,
                stop_requested: false,
            },
        );
        cx.notify();
        Ok(())
    }
}

async fn run(
    host: &WeakEntity<PersonalProject>,
    id: Uuid,
    command: String,
    cx: &mut AsyncApp,
) -> Progress {
    let launch = host.update(cx, |host, cx| {
        if host
            .terminals
            .get(&id)
            .is_none_or(|task| task.stop_requested)
        {
            return Ok(None);
        }
        host.require_trust(cx)?;
        let (_, root) = host.folders.first().ok_or(Problem::Denied)?;
        let shell = Shell::Program(util::get_default_system_shell());
        let (program, mut args) = ShellBuilder::new(&shell, cfg!(windows))
            .non_interactive()
            .build(Some(command), &[]);
        match shell.shell_kind(cfg!(windows)) {
            ShellKind::PowerShell | ShellKind::Pwsh => {
                args.insert(0, "-NoProfile".into());
                args.insert(0, "-NonInteractive".into());
            }
            ShellKind::Cmd => args.insert(0, "/D".into()),
            _ => {}
        }
        let task = SpawnInTerminal {
            id: TaskId(id.to_string()),
            label: "Personal task".into(),
            full_label: "Personal task".into(),
            command: Some(program),
            args,
            cwd: Some(root.to_path_buf()),
            use_new_terminal: true,
            ..Default::default()
        };
        let task = host
            .project
            .update(cx, |project, cx| project.create_terminal_task(task, cx));
        Ok(Some(task))
    });
    let launch = match launch {
        Ok(Ok(Some(launch))) => launch,
        Ok(Ok(None)) => return Progress::new(Phase::Interrupted, "Cancelled before starting."),
        Ok(Err(problem)) => return failed(problem),
        Err(_) => return failed(Problem::Unavailable),
    };
    let Ok(terminal) = launch.await else {
        return Progress::new(
            Phase::Failed,
            "Could not open the task terminal. Check the shell and project on the laptop.",
        );
    };

    let attached = host.update(cx, |host, cx| {
        let task = host.terminals.get_mut(&id)?;
        // Zed sends one exit status. Only the host consumes it and shares the result with all waiters.
        let completion = terminal.read(cx).wait_for_completed_task(cx);
        task.terminal = Some(terminal.clone());
        task.subscription = Some(cx.subscribe(&terminal, move |_, _, event, cx| {
            if matches!(event, Event::Wakeup | Event::OutputReplaced) {
                cx.emit(TerminalUpdated { id });
                cx.notify();
            }
        }));
        if task.stop_requested {
            task.stop(cx);
        }
        cx.emit(TerminalUpdated { id });
        cx.notify();
        Some(completion)
    });
    let Ok(Some(completion)) = attached else {
        terminal.update(cx, |terminal, _| terminal.kill_active_task());
        return Progress::new(
            Phase::Unknown,
            "The project closed during launch. Check the laptop before retrying.",
        );
    };
    let status = completion.await;
    let stopped = host.read_with(cx, |host, _| {
        host.terminals
            .get(&id)
            .is_some_and(|task| task.stop_requested)
    });
    let phase = match status {
        Some(status) if status.success() => Phase::Complete,
        _ if matches!(stopped, Ok(true)) => Phase::Interrupted,
        Some(_) => Phase::Failed,
        None => Phase::Unknown,
    };
    let text = terminal.read_with(cx, |terminal, _| output(terminal));
    Progress::new(phase, text)
}

fn output(terminal: &Terminal) -> String {
    bounded_output(terminal.get_content())
}

pub(super) fn bounded_output(mut text: String) -> String {
    const LIMIT: usize = 1024 * 1024;
    const NOTICE: &str = "[Earlier output omitted. Check the laptop terminal.]\n";
    if text.len() > LIMIT {
        let offset = text.ceil_char_boundary(text.len() - (LIMIT - NOTICE.len()));
        text.replace_range(..offset, NOTICE);
    }
    text
}
