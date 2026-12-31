//! Chooses the PC that a chat runs on, from the message box of the chat.

use acp_thread::{AcpThread, ThreadStatus};
use agent_ui::ConversationView;
use gpui::{
    AnyElement, App, AsyncWindowContext, Entity, SharedString, Task, WeakEntity, Window,
    WindowHandle, prelude::*,
};
use pc_link::{PcKind, PcLink};
use pc_sync::{Files, Moved, PcSync, Repository, other_pc};
use ui::{ContextMenu, PopoverMenu, Tooltip, prelude::*};
use util::{ResultExt as _, path_list::PathList};
use workspace::{MultiWorkspace, Workspace, notifications::NotifyTaskExt as _};

use crate::{
    parts::note,
    question::{self, Question, Row, RowKind, workspace_of},
};

pub(crate) fn init(cx: &mut App) {
    agent_ui::add_message_box_button(button, cx);
    workspace::set_confirm_closing_zed(confirm_closing, cx);
}

fn button(
    view: &WeakEntity<ConversationView>,
    thread: &Entity<AcpThread>,
    cx: &App,
) -> Option<AnyElement> {
    let sync = PcSync::global(cx)?;
    let sync = sync.read(cx);
    let this_pc = sync.this_pc(cx)?;
    let other = other_pc(this_pc);
    let chat = thread.read(cx);
    let agent_id = chat.connection().agent_id();
    if !PcSync::can_sync_agent(agent_id.as_ref()) || chat.project().read(cx).is_remote() {
        return None;
    }
    let selected = if PcSync::runs_elsewhere(chat) {
        other
    } else {
        this_pc
    };
    let moving = sync.moving_to(agent_id.as_ref(), chat.session_id());
    let is_connected = sync.is_connected(cx);
    let label = match moving {
        Some(place) if chat.status() != ThreadStatus::Idle => {
            format!("Goes to the {} when done", place.lowercase())
        }
        Some(place) => format!("Going to the {}", place.lowercase()),
        None => format!("Runs on: {}", selected.label()),
    };
    let tooltip = if is_connected {
        "Choose which PC runs tools and tests".to_string()
    } else {
        format!("The {} is not connected", other.lowercase())
    };
    let view = view.clone();
    let thread = thread.downgrade();
    Some(
        PopoverMenu::new("runs-on-menu")
            .trigger_with_tooltip(
                Button::new("runs-on", label)
                    .label_size(LabelSize::Small)
                    .color(Color::Muted)
                    .disabled(!is_connected)
                    .end_icon(
                        Icon::new(IconName::ChevronDown)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    ),
                Tooltip::text(tooltip),
            )
            .anchor(gpui::Anchor::BottomRight)
            .menu(move |window, cx| {
                let view = view.clone();
                let thread = thread.clone();
                Some(ContextMenu::build(window, cx, move |mut menu, _, _| {
                    menu = menu.header("Run tools and tests on");
                    for pc in [PcKind::Desktop, PcKind::Laptop] {
                        let view = view.clone();
                        let thread = thread.clone();
                        menu = menu.custom_entry(
                            move |_, cx| choice(pc, moving.unwrap_or(selected), cx),
                            move |window, cx| {
                                choose(&view, &thread, pc, selected, window, cx);
                            },
                        );
                    }
                    menu
                }))
            })
            .into_any_element(),
    )
}

/// What it means for something that runs on `pc` when the client is off. The
/// server is the one that stays on.
pub fn when_off(pc: PcKind, cx: &App) -> Option<String> {
    let link = PcLink::global(cx)?.read(cx);
    let server = link.server_pc()?;
    let client = if link.is_server() {
        format!("the {}", server.other().lowercase())
    } else {
        "this PC".into()
    };
    Some(if pc == server {
        format!("Goes on when {client} is off")
    } else {
        format!("Stops when {client} is off")
    })
}

fn choice(pc: PcKind, selected: PcKind, cx: &App) -> AnyElement {
    h_flex()
        .w(rems(15.))
        .py_1()
        .justify_between()
        .child(
            v_flex()
                .child(Label::new(pc.label()))
                .children(when_off(pc, cx).map(note)),
        )
        .when(pc == selected, |this| {
            this.child(
                Icon::new(IconName::Check)
                    .size(IconSize::Small)
                    .color(Color::Accent),
            )
        })
        .into_any_element()
}

fn choose(
    view: &WeakEntity<ConversationView>,
    thread: &WeakEntity<AcpThread>,
    place: PcKind,
    selected: PcKind,
    window: &mut Window,
    cx: &mut App,
) {
    let (Some(sync), Some(thread)) = (PcSync::global(cx), thread.upgrade()) else {
        return;
    };
    let chat = thread.read(cx);
    if place == selected {
        let agent_id = chat.connection().agent_id();
        let session = chat.session_id().clone();
        sync.update(cx, |sync, cx| {
            sync.cancel_move(agent_id.as_ref(), &session, cx)
        });
        return;
    }
    if chat.status() == ThreadStatus::Idle {
        move_chat(view, place, window, cx);
        return;
    }
    let title = chat
        .title()
        .unwrap_or_else(|| "This chat is working".into());
    let Some(workspace) = workspace_of(window, cx) else {
        return;
    };
    let answer = question::ask(
        Question {
            title: "This chat is still working".into(),
            text: format!(
                "Move it to the {} now, or when the task is done? If some files are not in Git by \
                 then, Zed asks about them first.",
                place.lowercase()
            )
            .into(),
            rows: vec![Row {
                kind: RowKind::Working,
                name: title,
                state: SharedString::default(),
            }],
            buttons: vec!["Move when done".into(), "Stop and move now".into()],
        },
        &workspace,
        window,
        cx,
    );
    let view = view.clone();
    let thread = thread.downgrade();
    window
        .spawn(cx, async move |cx| {
            let Ok(answer) = answer.await else {
                return;
            };
            cx.update(|window, cx| {
                if answer == 1 {
                    thread
                        .update(cx, |thread, cx| thread.cancel(cx).detach())
                        .log_err();
                }
                move_chat(&view, place, window, cx);
            })
            .log_err();
        })
        .detach();
}

fn move_chat(
    view: &WeakEntity<ConversationView>,
    place: PcKind,
    window: &mut Window,
    cx: &mut App,
) {
    let (Some(sync), Some(workspace)) = (PcSync::global(cx), workspace_of(window, cx)) else {
        return;
    };
    let view = view.clone();
    let weak_workspace = workspace.downgrade();
    let moving = window.spawn(cx, async move |cx| {
        let mut files = Files::Ask;
        loop {
            let Some(view) = view.upgrade() else {
                return Ok(());
            };
            let is_pushing = files == Files::Push;
            let moving = cx.update(|window, cx| {
                if is_pushing {
                    question::show_progress(
                        "Moving this chat",
                        "Committing and pushing the files",
                        &workspace,
                        window,
                        cx,
                    );
                }
                sync.update(cx, |sync, cx| {
                    sync.move_chat(view, window.window_handle(), place, files, cx)
                })
            })?;
            let moved = moving.await;
            if is_pushing {
                hide_dialog(&workspace, cx)?;
            }
            let Moved::NotInGit(repositories) = moved? else {
                return anyhow::Ok(());
            };
            let answer = cx.update(|window, cx| {
                question::ask(files_question(place, &repositories), &workspace, window, cx)
            })?;
            files = match answer.await {
                Ok(0) => Files::Push,
                Ok(_) => Files::Leave,
                Err(_) => return Ok(()),
            };
        }
    });
    moving.detach_and_notify_err(weak_workspace, window, cx);
}

fn files_question(place: PcKind, repositories: &[Repository]) -> Question {
    let files: usize = repositories.iter().map(|one| one.files.len()).sum();
    let commits: usize = repositories.iter().map(|one| one.not_pushed).sum();
    let names: Vec<&str> = repositories.iter().map(|one| one.name.as_str()).collect();
    let names = names.join(" and ");
    let place = place.lowercase();
    let what = match (files, commits) {
        (0, 1) => format!("1 commit in {names} is not pushed yet"),
        (0, commits) => format!("{commits} commits in {names} are not pushed yet"),
        (1, _) => format!("1 file in {names} is not in Git yet"),
        (files, _) => format!("{files} files in {names} are not in Git yet"),
    };
    let it = if files + commits == 1 { "it" } else { "them" };
    let rows = if files > 0 {
        repositories
            .iter()
            .flat_map(|one| &one.files)
            .map(|file| Row {
                kind: RowKind::File,
                name: file.path.clone().into(),
                state: if file.is_new { "new" } else { "changed" }.into(),
            })
            .collect()
    } else {
        repository_rows(repositories)
    };
    Question {
        title: format!("Move this chat to the {place}?").into(),
        text: format!("{what}, so the {place} does not have {it}.").into(),
        rows,
        buttons: vec![
            if files > 0 {
                "Commit, push and move"
            } else {
                "Push and move"
            }
            .into(),
            format!("Move without {it}").into(),
        ],
    }
}

fn repository_rows(repositories: &[Repository]) -> Vec<Row> {
    repositories
        .iter()
        .map(|repository| {
            let state = match (repository.files.len(), repository.not_pushed) {
                (0, 1) => "1 commit not pushed".to_string(),
                (0, commits) => format!("{commits} commits not pushed"),
                (1, _) => format!("1 file, branch {}", repository.branch),
                (files, _) => format!("{files} files, branch {}", repository.branch),
            };
            Row {
                kind: RowKind::Project,
                name: repository.name.clone().into(),
                state: state.into(),
            }
        })
        .collect()
}

fn hide_dialog(workspace: &Entity<Workspace>, cx: &mut AsyncWindowContext) -> anyhow::Result<()> {
    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| workspace.hide_modal(window, cx));
    })
}

/// Next to the name of a project in the list of chats.
pub fn project_badge(project: &PathList, cx: &App) -> Option<AnyElement> {
    let repositories = PcSync::global(cx)?.read(cx).not_in_git(project);
    let files: usize = repositories.iter().map(|one| one.files.len()).sum();
    let commits: usize = repositories.iter().map(|one| one.not_pushed).sum();
    let text = match (files, commits) {
        (0, 0) => return None,
        (0, commits) => format!("{commits} not pushed"),
        (files, _) => format!("{files} not in Git"),
    };
    Some(
        Label::new(text)
            .size(LabelSize::Small)
            .color(Color::Warning)
            .into_any_element(),
    )
}

/// Asks what to do with files that the other PC can not see, when Zed closes.
pub fn confirm_closing(window: WindowHandle<MultiWorkspace>, cx: &mut App) -> Option<Task<bool>> {
    let sync = PcSync::global(cx)?;
    sync.read(cx).this_pc(cx)?;
    Some(cx.spawn(async move |cx| {
        sync.update(cx, |sync, cx| sync.look_at_git(cx)).await;
        let repositories = sync.read_with(cx, |sync, _| sync.all_not_in_git());
        if repositories.is_empty() {
            return true;
        }
        let asking = window.update(cx, |multi_workspace, window, cx| {
            window.activate_window();
            let workspace = multi_workspace.workspace().clone();
            let window_handle = window.window_handle();
            // The window is in use right here.
            cx.spawn(async move |_, cx| {
                window_handle.update(cx, |_, window, cx| {
                    let has_files = repositories.iter().any(|one| !one.files.is_empty());
                    let question = Question {
                        title: "Close Zed?".into(),
                        text: "You still have files that are not in Git. Your other PC cannot see \
                               them."
                            .into(),
                        rows: repository_rows(&repositories),
                        buttons: vec![
                            if has_files { "Commit and push" } else { "Push" }.into(),
                            "Close anyway".into(),
                        ],
                    };
                    let answer = question::ask(question, &workspace, window, cx);
                    (workspace, answer)
                })
            })
        });
        let Some((workspace, answer)) = (match asking {
            Ok(asking) => asking.await.log_err(),
            Err(_) => return true,
        }) else {
            return true;
        };
        match answer.await {
            Ok(0) => {}
            Ok(_) => return true,
            Err(_) => return false,
        }
        let pushing = window.update(cx, |_, window, cx| {
            let workspace = workspace.clone();
            window.defer(cx, move |window, cx| {
                question::show_progress(
                    "Closing Zed",
                    "Committing and pushing the files",
                    &workspace,
                    window,
                    cx,
                );
            });
            sync.update(cx, |sync, cx| sync.commit_and_push_all(cx))
        });
        let Some(pushing) = pushing.log_err() else {
            return false;
        };
        let result = pushing.await;
        window
            .update(cx, |_, window, cx| {
                window.defer(cx, move |window, cx| {
                    workspace.update(cx, |workspace, cx| {
                        workspace.hide_modal(window, cx);
                        if let Err(error) = &result {
                            workspace.show_error(format!("{error:#}"), cx);
                        }
                    });
                });
            })
            .log_err();
        sync.read_with(cx, |sync, _| sync.all_not_in_git().is_empty())
    }))
}
