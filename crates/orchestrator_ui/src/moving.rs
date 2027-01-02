//! Zed closes while tasks work: they can go on on the other PC.

use agent::ZED_AGENT_ID;
use agent_client_protocol::v2::schema as acp;
use agent_ui::thread_metadata_store::ThreadMetadataStore;
use anyhow::{Context as _, Result};
use gpui::{App, AppContext as _, AsyncApp, Context, Entity, Task, TaskExt as _, WindowHandle};
use my_pcs_ui::question::{self, Question, Row, RowKind};
use orchestrator::{Chat, State, Task as Work, TaskId, worktree};
use pc_link::PcKind;
use pc_sync::{PcSync, ProjectFolder, other_pc};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};
use util::{ResultExt as _, path_list::PathList};
use workspace::{MultiWorkspace, Workspace};

use crate::{
    board::{Ask, LeftBehind},
    manager::{Orchestrator, now},
    words,
};

/// Asks about the tasks that work, and then what the PCs always ask.
pub(crate) fn confirm_closing(
    window: WindowHandle<MultiWorkspace>,
    cx: &mut App,
) -> Option<Task<bool>> {
    let orchestrator = Orchestrator::global(cx)?;
    let is_working = orchestrator
        .read(cx)
        .queue
        .tasks(None)
        .iter()
        .any(|task| task.is_going());
    if !is_working {
        return my_pcs_ui::confirm_closing(window, cx);
    }
    Some(cx.spawn(async move |cx| {
        let may_close = match ask_about_tasks(&orchestrator, window, cx).await {
            Ok(may_close) => may_close,
            Err(error) => {
                show_error(window, error, cx);
                false
            }
        };
        let may_close = may_close
            && match cx.update(|cx| my_pcs_ui::confirm_closing(window, cx)) {
                Some(asking) => asking.await,
                None => true,
            };
        if !may_close {
            orchestrator.update(cx, |orchestrator, cx| {
                orchestrator.is_closing = false;
                orchestrator.changed(cx);
            });
        }
        may_close
    }))
}

fn closing_question(tasks: &[&Work], there: Option<PcKind>) -> Question {
    let (title, they) = match tasks.len() {
        1 => ("1 task still works on this PC".to_string(), "It stops"),
        count => (format!("{count} tasks still work on this PC"), "They stop"),
    };
    let is_one = tasks.len() == 1;
    let (text, buttons) = match there {
        Some(there) => {
            let (they_can, branches) = if is_one {
                ("it", "its own branch")
            } else {
                ("they", "their own branches")
            };
            let there = there.lowercase();
            (
                format!(
                    "{they} when you close Zed. On the {there} {they_can} can go on, together with \
                     this chat. Zed first commits and pushes {branches}, so the {there} has the \
                     files."
                ),
                vec![
                    "Commit, push and move".into(),
                    if is_one {
                        "Stop it and close"
                    } else {
                        "Stop them and close"
                    }
                    .into(),
                ],
            )
        }
        None => (
            format!(
                "{they} when you close Zed, and {} on when you open it again.",
                if is_one { "goes" } else { "go" }
            ),
            vec!["Close Zed".into()],
        ),
    };
    Question {
        title: title.into(),
        text: text.into(),
        rows: tasks
            .iter()
            .map(|task| Row {
                kind: RowKind::Working,
                name: task.title.clone().into(),
                state: match &task.state {
                    State::Working { since, .. } => words::how_long(*since, now()),
                    _ => "has a question".into(),
                }
                .into(),
            })
            .collect(),
        buttons,
    }
}

async fn ask_about_tasks(
    orchestrator: &Entity<Orchestrator>,
    window: WindowHandle<MultiWorkspace>,
    cx: &mut AsyncApp,
) -> Result<bool> {
    let (question, moving) = orchestrator.read_with(cx, |orchestrator, cx| {
        let tasks = orchestrator.queue.tasks(None);
        let going: Vec<&Work> = tasks.into_iter().filter(|task| task.is_going()).collect();
        let moving = orchestrator.tasks_to_move(cx);
        let there = moving
            .iter()
            .any(|id| going.iter().any(|task| task.id == *id))
            .then(|| other_pc(orchestrator.this_pc(cx)));
        (closing_question(&going, there), moving)
    });
    let can_move = question.buttons.len() > 1;
    let (workspace, answer) = in_window(window, cx, |workspace, window, cx| {
        window.activate_window();
        question::ask(question, workspace, window, cx)
    })
    .await?;
    let Ok(answer) = answer.await else {
        return Ok(false);
    };
    orchestrator.update(cx, |orchestrator, _| orchestrator.is_closing = true);
    if !can_move || answer != 0 {
        return Ok(true);
    }
    in_window(window, cx, |workspace, window, cx| {
        question::show_progress(
            "Closing Zed",
            "Committing and pushing the files of the tasks",
            workspace,
            window,
            cx,
        );
    })
    .await?;
    let mut result = Ok(true);
    let coordinators = orchestrator.read_with(cx, |orchestrator, cx| {
        orchestrator.coordinators_of(&moving, cx)
    });
    for id in moving {
        if let Err(error) = move_away(orchestrator, id, cx).await {
            result = Err(error);
            break;
        }
    }
    if result.is_ok() {
        for chat in coordinators {
            hand_over(&chat, cx).await.log_err();
        }
    }
    window
        .update(cx, |_, window, cx| {
            window.defer(cx, move |window, cx| {
                workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
            });
        })
        .log_err();
    result
}

/// The window itself is in use while it asks whether it may close.
async fn in_window<R: 'static>(
    window: WindowHandle<MultiWorkspace>,
    cx: &mut AsyncApp,
    work: impl FnOnce(&Entity<Workspace>, &mut gpui::Window, &mut App) -> R + 'static,
) -> Result<(Entity<Workspace>, R)> {
    let working = window.update(cx, |multi_workspace, window, cx| {
        let workspace = multi_workspace.workspace().clone();
        let window = window.window_handle();
        cx.spawn(async move |_, cx| {
            window.update(cx, |_, window, cx| {
                let result = work(&workspace, window, cx);
                (workspace, result)
            })
        })
    })?;
    working.await
}

fn show_error(window: WindowHandle<MultiWorkspace>, error: anyhow::Error, cx: &mut AsyncApp) {
    log::error!("orchestrator: the tasks did not move: {error:#}");
    window
        .update(cx, |multi_workspace, window, cx| {
            let workspace = multi_workspace.workspace().clone();
            window.defer(cx, move |_, cx| {
                workspace.update(cx, |workspace, cx| {
                    workspace.show_error(format!("{error:#}"), cx)
                });
            });
        })
        .log_err();
}

impl Orchestrator {
    /// The project of a task, when the other PC can get it.
    fn shared_project(&self, project: &str) -> Option<ProjectFolder> {
        self.projects
            .values()
            .find(|known| known.key == project && known.git_address.is_some())
            .cloned()
    }

    /// The coordinators of these tasks that run here.
    fn coordinators_of(&self, tasks: &[TaskId], cx: &App) -> Vec<Chat> {
        let projects: BTreeSet<&str> = tasks
            .iter()
            .filter_map(|id| Some(self.queue.task(*id).ok()?.project.as_str()))
            .collect();
        projects
            .into_iter()
            .filter_map(|project| self.queue.coordinator(project))
            .filter(|chat| runs_on(chat, cx) == Some(self.this_pc(cx)))
            .cloned()
            .collect()
    }

    /// The tasks that work or wait here and can go on there.
    fn tasks_to_move(&self, cx: &App) -> Vec<TaskId> {
        if !self.is_connected(cx) {
            return Vec::new();
        }
        let mut moving: Vec<TaskId> = Vec::new();
        let tasks = self.queue.tasks(None);
        for task in &tasks {
            let has_first = task.start_after.is_none_or(|first| {
                task.run > 0
                    || moving.contains(&first)
                    || tasks
                        .iter()
                        .find(|task| task.id == first)
                        .is_none_or(|first| matches!(first.state, State::Done(_)))
            });
            if (task.is_going() || task.state == State::Waiting)
                && has_first
                && !self.busy.contains(&task.id)
                && self.shared_project(&task.project).is_some()
            {
                moving.push(task.id);
            }
        }
        moving
    }
}

fn runs_on(chat: &Chat, cx: &App) -> Option<PcKind> {
    let session = acp::SessionId::new(chat.session.clone());
    PcSync::global(cx)?.read(cx).place(&chat.agent, &session)
}

async fn move_away(
    orchestrator: &Entity<Orchestrator>,
    id: TaskId,
    cx: &mut AsyncApp,
) -> Result<()> {
    let result = try_to_move(orchestrator, id, cx).await;
    orchestrator.update(cx, |orchestrator, cx| {
        orchestrator.busy.remove(&id);
        if result.is_err() {
            orchestrator.queue.stay(id, now()).log_err();
        }
        orchestrator.changed(cx);
    });
    result
}

async fn hand_over(chat: &Chat, cx: &mut AsyncApp) -> Result<()> {
    if chat.agent != ZED_AGENT_ID.as_ref() {
        return Ok(());
    }
    let Some(sync) = cx.update(|cx| PcSync::global(cx)) else {
        return Ok(());
    };
    let session = acp::SessionId::new(chat.session.clone());
    sync.update(cx, |sync, cx| sync.hand_over(&chat.agent, &session, cx))
        .await
}

async fn try_to_move(
    orchestrator: &Entity<Orchestrator>,
    id: TaskId,
    cx: &mut AsyncApp,
) -> Result<()> {
    let (task, folder, project, coordinator, stopping) =
        orchestrator.update(cx, |orchestrator, cx| {
            let task = orchestrator.queue.to_move(id)?;
            let folder = orchestrator
                .shared_project(&task.project)
                .context("The other PC does not have this project")?;
            let project = orchestrator.project_folder(&task.project)?;
            let coordinator = orchestrator.queue.coordinator(&task.project).cloned();
            orchestrator.busy.insert(id);
            orchestrator.count(id, cx);
            let stopping = orchestrator
                .running
                .remove(&id)
                .map(|running| running.chat.update(cx, |chat, cx| chat.stop(cx)));
            anyhow::Ok((task, folder, project, coordinator, stopping))
        })?;
    if let Some(stopping) = stopping {
        stopping.await.log_err();
    }
    if let Some(worktree) = task.worktree.clone() {
        let (project, title) = (project.clone(), task.title.clone());
        cx.background_spawn(async move {
            pc_sync::ensure_no_secrets(Path::new(&worktree.path)).await?;
            worktree::send(&project, &worktree, &title).await
        })
        .await
        .with_context(|| format!("{} stays on this PC", task.title))?;
    }
    if let Some(chat) = &task.chat {
        // The task can also go on in a new chat.
        hand_over(chat, cx).await.log_err();
    }
    orchestrator
        .update(cx, |orchestrator, cx| {
            orchestrator.ask::<()>(
                Ask::Take {
                    task: Box::new(task.clone()),
                    folder,
                    coordinator,
                },
                cx,
            )
        })
        .await
        .with_context(|| format!("{} stays on this PC", task.title))?;
    orchestrator.update(cx, |orchestrator, _| {
        orchestrator.queue.forget(id)?;
        if let Some(worktree) = task.worktree.clone() {
            orchestrator.left_behind.push(LeftBehind {
                project: task.project.clone(),
                worktree,
                chat: task.chat.clone(),
            });
            orchestrator.save_left_behind();
        }
        anyhow::Ok(())
    })?;
    if let Some(worktree) = task.worktree {
        cx.background_spawn(async move { worktree::forget_sent(&project, &worktree).await })
            .await
            .log_err();
    }
    Ok(())
}

/// Removes the copy of a task that moved.
pub(crate) fn remove(
    left: LeftBehind,
    orchestrator: &mut Orchestrator,
    cx: &mut Context<Orchestrator>,
) {
    let Some(project) = orchestrator.project_folder(&left.project).log_err() else {
        return;
    };
    cx.spawn(async move |_, cx| {
        let path = PathBuf::from(&left.worktree.path);
        crate::running::leave_worktree(left.chat, &path, &project, cx).await?;
        cx.background_spawn(async move { worktree::remove(&project, &left.worktree).await })
            .await
    })
    .detach_and_log_err(cx);
}

/// Goes on with a task of the other PC.
pub(crate) async fn take(
    orchestrator: &Entity<Orchestrator>,
    mut task: Work,
    mut folder: ProjectFolder,
    coordinator: Option<Chat>,
    cx: &mut AsyncApp,
) -> Result<()> {
    let sync = cx
        .update(|cx| PcSync::global(cx))
        .context("the PCs are not connected")?;
    let project = sync
        .update(cx, |sync, cx| sync.get_folder(folder.clone(), cx))
        .await?;
    let worktrees = orchestrator.read_with(cx, |orchestrator, _| orchestrator.folder.clone());
    if let Some(sent) = task.worktree.take() {
        let (project, id) = (project.clone(), task.id);
        let worktree = cx
            .background_spawn(async move {
                worktree::receive(&project, &worktrees.join("worktrees"), id, &sent).await
            })
            .await?;
        let goes_on = task
            .chat
            .as_ref()
            .is_some_and(|chat| use_chat(chat, &worktree.path, cx));
        if !goes_on && task.chat.take().is_some() {
            let pc = cx.update(|cx| other_pc(orchestrator.read(cx).this_pc(cx)));
            task.next_message = Some(format!(
                "{}\n\nThis task already began on the {}, and its files are here. Look at them \
                 first and go on.",
                task.prompt,
                pc.lowercase()
            ));
        }
        task.worktree = Some(worktree);
        task.needs_setup = true;
    }
    orchestrator.update(cx, |orchestrator, cx| {
        let key = orchestrator.queue.name_of(&task.project).to_string();
        folder.key = key.clone();
        orchestrator
            .queue
            .set_folder(&key, &project.to_string_lossy())?;
        orchestrator.projects.insert(project, folder);
        if let Some(chat) = coordinator
            && orchestrator.queue.coordinator(&key).is_none()
        {
            orchestrator.queue.set_coordinator(&key, chat)?;
        }
        orchestrator.remember_asked_there(task.request);
        orchestrator.queue.take(task)?;
        orchestrator.changed(cx);
        anyhow::Ok(())
    })
}

/// Whether the chat can go on in the copy of the project on this PC. Claude and
/// Codex only find a chat back in the folder where it began.
fn use_chat(chat: &Chat, worktree: &str, cx: &mut AsyncApp) -> bool {
    if chat.agent != ZED_AGENT_ID.as_ref() {
        return false;
    }
    cx.update(|cx| {
        let this_pc = PcSync::global(cx).and_then(|sync| sync.read(cx).this_pc(cx));
        if this_pc.is_none() || runs_on(chat, cx) != this_pc {
            return false;
        }
        let Some(store) = ThreadMetadataStore::try_global(cx) else {
            return false;
        };
        store.update(cx, |store, cx| {
            let session = acp::SessionId::new(chat.session.clone());
            let Some(thread) = store
                .entry_by_session(&session)
                .map(|entry| entry.thread_id)
            else {
                return false;
            };
            store.unarchive(thread, cx);
            store.update_working_directories(thread, PathList::new(&[Path::new(worktree)]), cx);
            true
        })
    })
}
