use std::{cell::Cell, rc::Rc};

use anyhow::{Context as _, Result};
use gpui::{
    AnyWindowHandle, App, AsyncApp, Global, PromptButton, PromptLevel, Task, TaskExt, Window,
    WindowHandle,
};
use settings::Settings as _;
use util::ResultExt as _;
use uuid::Uuid;

use crate::{CloseIntent, MultiWorkspace, WorkspaceSettings};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Reason {
    Quit,
    Restart,
    StopServer,
    RestartServer,
    ChangeMode,
}

/// Return one entry per execution, including queued work and pending approvals.
/// A new command in an existing thread needs a new command ID.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ActiveThread {
    pub project_id: String,
    pub thread_id: String,
    pub command_id: Uuid,
    pub project_name: String,
    pub thread_name: String,
    pub status: String,
}

type Snapshot = dyn Fn(Reason, &App) -> Vec<ActiveThread>;
type TryStop = dyn Fn(Reason, &[ActiveThread], &mut App) -> Result<Option<Task<Result<()>>>>;

enum Decision {
    Proceed,
    Confirm(Vec<ActiveThread>),
    Stopping(Task<Result<()>>),
}

#[derive(Clone)]
struct Hooks {
    snapshot: Rc<Snapshot>,
    try_stop: Rc<TryStop>,
}

impl Global for Hooks {}

/// Both callbacks run on the GPUI foreground. Return only work this action
/// would interrupt. In one operation, try_stop must verify the approved IDs,
/// close admission even for an empty list, and request a durable stop.
/// Return Ok(false) without side effects if new work won the race.
pub fn install(
    snapshot: impl Fn(Reason, &App) -> Vec<ActiveThread> + 'static,
    try_stop: impl Fn(Reason, &[ActiveThread], &mut App) -> Result<bool> + 'static,
    cx: &mut App,
) {
    install_async(
        snapshot,
        move |reason, approved, cx| Ok(try_stop(reason, approved, cx)?.then(|| Task::ready(Ok(())))),
        cx,
    );
}

/// Like install, but await cancellation and persistence before removing a window.
/// Close admission synchronously. Return None to refresh or Some(task) to wait.
pub fn install_async(
    snapshot: impl Fn(Reason, &App) -> Vec<ActiveThread> + 'static,
    try_stop: impl Fn(Reason, &[ActiveThread], &mut App) -> Result<Option<Task<Result<()>>>> + 'static,
    cx: &mut App,
) {
    cx.set_global(Hooks {
        snapshot: Rc::new(snapshot),
        try_stop: Rc::new(try_stop),
    });
}

/// Settings must only change mode or stop/restart the server on success.
pub fn confirm_and_stop(reason: Reason, window: &mut Window, cx: &mut App) -> Task<bool> {
    let window = window.window_handle();
    cx.spawn(async move |cx| {
        let Some(attempt) = Attempt::begin(reason, Some(window), cx) else {
            return false;
        };
        attempt.finish(cx).await
    })
}

#[derive(Default)]
struct Pending(Rc<Cell<bool>>);

impl Global for Pending {}

struct Attempt {
    pending: Rc<Cell<bool>>,
    reason: Reason,
    window: Option<AnyWindowHandle>,
    closing_window: bool,
    approved: Vec<ActiveThread>,
}

impl Drop for Attempt {
    fn drop(&mut self) {
        self.pending.set(false);
    }
}

impl Attempt {
    fn begin(reason: Reason, window: Option<AnyWindowHandle>, cx: &AsyncApp) -> Option<Self> {
        // A second close event must not replace the first prompt or run a
        // competing save. The guard belongs to this App, including in tests.
        let pending = cx.update(|cx| cx.default_global::<Pending>().0.clone());
        if pending.replace(true) {
            return None;
        }
        Some(Self {
            pending,
            reason,
            window,
            closing_window: false,
            approved: Vec::new(),
        })
    }

    fn affects_server(&self, cx: &App) -> bool {
        !self.closing_window
            || (crate::closing_last_window_quits_app(cx)
                && !cx.windows().into_iter().any(|window| {
                    Some(window) != self.window && window.downcast::<MultiWorkspace>().is_some()
                }))
    }

    async fn confirm_before_save(&mut self, confirm_quit: bool, cx: &mut AsyncApp) -> bool {
        let threads = cx.update(|cx| {
            cx.try_global::<Hooks>()
                .filter(|_| self.affects_server(cx))
                .map(|hooks| (hooks.snapshot)(self.reason, cx))
                .unwrap_or_default()
        });
        if !threads.is_empty() {
            return self.confirm(threads, cx).await;
        }

        if confirm_quit && let Some(window) = self.window {
            let (question, action) = match self.reason {
                Reason::Restart => ("Are you sure you want to restart?", "Restart"),
                _ => ("Are you sure you want to quit?", "Quit"),
            };
            let Some(answer) = window
                .update(cx, |_, window, cx| {
                    window.prompt(PromptLevel::Info, question, None, &[action, "Cancel"], cx)
                })
                .log_err()
            else {
                return false;
            };
            return answer.await == Ok(0);
        }
        true
    }

    async fn confirm(&mut self, threads: Vec<ActiveThread>, cx: &mut AsyncApp) -> bool {
        let Some(window) = self.window else {
            return false;
        };
        let Some(answer) = window
            .update(cx, |_, window, cx| {
                let system = cfg!(not(any(target_os = "linux", target_os = "freebsd")))
                    && WorkspaceSettings::get_global(cx).use_system_prompts;
                let (question, details, buttons) = warning(self.reason, &threads, system);
                window.activate_window();
                window.prompt(
                    PromptLevel::Warning,
                    &question,
                    Some(&details),
                    &buttons,
                    cx,
                )
            })
            .log_err()
        else {
            return false;
        };
        if answer.await != Ok(1) {
            return false;
        }
        self.approved = threads;
        true
    }

    fn check_and_stop(&self, cx: &mut App) -> Result<Decision> {
        if let Some(window) = self.window {
            anyhow::ensure!(
                cx.windows().contains(&window),
                "The originating window was closed"
            );
        }
        let Some(hooks) = cx
            .try_global::<Hooks>()
            .cloned()
            .filter(|_| self.affects_server(cx))
        else {
            return Ok(Decision::Proceed);
        };

        // Don't yield between the final foreground snapshot and the controller's
        // atomic gate. A network worker may still enqueue a command in between.
        let threads = (hooks.snapshot)(self.reason, cx);
        if !covers(&self.approved, &threads) {
            return Ok(Decision::Confirm(threads));
        }
        if let Some(task) = (hooks.try_stop)(self.reason, &threads, cx)? {
            return Ok(Decision::Stopping(task));
        }
        let updated = (hooks.snapshot)(self.reason, cx);
        anyhow::ensure!(
            !covers(&self.approved, &updated),
            "The server could not stop safely"
        );
        Ok(Decision::Confirm(updated))
    }

    async fn finish(mut self, cx: &mut AsyncApp) -> bool {
        let result = loop {
            match cx.update(|cx| self.check_and_stop(cx)) {
                Ok(Decision::Proceed) => return true,
                Ok(Decision::Confirm(threads)) => {
                    if !self.confirm(threads, cx).await {
                        return false;
                    }
                }
                Ok(Decision::Stopping(task)) => break task.await,
                Err(error) => break Err(error),
            }
        };
        if let Err(error) = result {
            log::error!("Failed to stop active work: {error:#}");
            if let Some(window) = self.window
                && let Some(answer) = window.update(cx, |_, window, cx| {
                    window.prompt(PromptLevel::Critical,
                        "Zed-Personal blijft open.",
                        Some("Het werk kon niet veilig worden gestopt. Controleer de serverstatus en probeer het opnieuw."),
                        &["OK"], cx)
                }).log_err()
            {
                answer.await.log_err();
            }
            return false;
        }
        true
    }
}

pub fn covers(approved: &[ActiveThread], current: &[ActiveThread]) -> bool {
    current.iter().all(|thread| {
        approved.iter().any(|prior| {
            thread.command_id == prior.command_id
                && thread.project_id == prior.project_id
                && thread.thread_id == prior.thread_id
        })
    })
}

fn warning(
    reason: Reason,
    threads: &[ActiveThread],
    system: bool,
) -> (String, String, [PromptButton; 2]) {
    let (question, stop) = match reason {
        Reason::Quit => (
            "Wil je Zed-Personal afsluiten?",
            "Threads stoppen en afsluiten",
        ),
        Reason::Restart => (
            "Wil je Zed-Personal herstarten?",
            "Threads stoppen en herstarten",
        ),
        Reason::StopServer => ("Wil je de server stoppen?", "Threads en server stoppen"),
        Reason::RestartServer => (
            "Wil je de server herstarten?",
            "Threads stoppen en server herstarten",
        ),
        Reason::ChangeMode => (
            "Wil je van modus wisselen?",
            "Threads stoppen en van modus wisselen",
        ),
    };
    let mut ids = collections::HashSet::default();
    let label = |value: &str| {
        let text = value.replace(char::is_control, " ");
        if system {
            text
        } else {
            util::markdown::MarkdownEscaped(&text).to_string()
        }
    };
    let details = threads
        .iter()
        .map(|thread| {
            ids.insert((&thread.project_id, &thread.thread_id));
            format!(
                "• {} — {} — {}",
                label(&thread.thread_name),
                label(&thread.project_name),
                label(&thread.status)
            )
        })
        .collect::<Vec<_>>()
        .join(if system { "\n" } else { "  \n" });

    let message = match ids.len() {
        1 => format!("Er is nog 1 thread bezig. {question}"),
        count => format!("Er zijn nog {count} threads bezig. {question}"),
    };
    // Zed's non-native prompt currently binds Escape to the literal label "Cancel".
    let keep_open = if system { "Open houden" } else { "Cancel" };
    (
        message,
        details,
        [PromptButton::cancel(keep_open), PromptButton::new(stop)],
    )
}

pub(crate) fn has_active_work(reason: Reason, cx: &App) -> bool {
    cx.try_global::<Hooks>()
        .is_some_and(|hooks| !(hooks.snapshot)(reason, cx).is_empty())
}

pub async fn prepare_to_quit(reason: Reason, cx: &mut AsyncApp) -> bool {
    let (windows, prompt_window, confirm_quit) = cx.update(|cx| {
        let mut windows = cx
            .windows()
            .into_iter()
            .filter_map(|window| window.downcast::<MultiWorkspace>())
            .collect::<Vec<_>>();
        windows.sort_by_key(|window| window.is_active(cx) == Some(false));
        let prompt_window = windows
            .first()
            .map(|window| **window)
            .or_else(|| cx.active_window());
        (
            windows,
            prompt_window,
            WorkspaceSettings::get_global(cx).confirm_quit,
        )
    });
    let Some(mut attempt) = Attempt::begin(reason, prompt_window, cx) else {
        return false;
    };
    attempt.confirm_before_save(confirm_quit, cx).await
        && crate::prepare_windows_to_quit(&windows, reason, cx).await
        && attempt.finish(cx).await
}

pub(crate) fn close_disconnected_window(window: &mut Window, cx: &mut App) {
    // A disconnected workspace can still be the last window of a local host.
    if cx.has_global::<Hooks>()
        && let Some(handle) = window.window_handle().downcast::<MultiWorkspace>()
    {
        cx.spawn(async move |cx| close_window(handle, cx).await)
            .detach_and_log_err(cx);
    } else {
        window.remove_window();
    }
}

pub(crate) async fn close_window(
    window: WindowHandle<MultiWorkspace>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let Some(mut attempt) = Attempt::begin(Reason::Quit, Some(*window), cx) else {
        return Ok(());
    };
    attempt.closing_window = true;
    if !attempt.confirm_before_save(false, cx).await
        || !crate::prepare_window_to_close(window, CloseIntent::CloseWindow, cx)
            .await
            .context("preparing the window to close")?
    {
        return Ok(());
    }
    crate::flush_windows_serialization(&[window], cx).await;
    let close = attempt.finish(cx).await;
    window
        .update(cx, |multi_workspace, window, cx| {
            if close {
                window.remove_window();
            } else {
                for workspace in multi_workspace.workspaces() {
                    workspace.update(cx, |workspace, _| workspace.removing = false);
                }
            }
        })
        .context("finishing the window close request")
}

#[cfg(test)]
mod tests;
