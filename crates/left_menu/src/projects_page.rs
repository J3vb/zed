use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
};

use agent_ui::thread_metadata_store::ThreadMetadataStore;
use editor::{Editor, EditorEvent};
use gpui::{
    AnyElement, App, Context, Entity, FocusHandle, Focusable, Render, Subscription, WeakEntity,
    Window, prelude::*,
};
use put_on_git::ProjectState;
use recent_projects::{RemoteSettings, open_remote_project};
use remote::RemoteConnectionOptions;
use settings::Settings as _;
use ui::{Chip, TintColor, prelude::*};
use util::{ResultExt as _, paths::PathExt as _};
use workspace::{
    MultiWorkspace, OpenMode, OpenOptions, PathList, ProjectGroupKey, RecentWorkspace, Workspace,
    WorkspaceDb, notifications::DetachAndPromptErr as _,
};

use crate::{
    NewThreadPage,
    page::{PAGE_WIDTH, card, heading, page, search_field},
    put_on_git_page::{GitRuns, PutOnGitPage, RunState, panel},
};

struct ProjectEntry {
    key: ProjectGroupKey,
    /// The folders to open, which can be a linked worktree of the project.
    paths: PathList,
    name: SharedString,
    location: SharedString,
    is_open: bool,
    branch: Option<SharedString>,
    thread_count: usize,
    /// The folder, if the project is one folder on this PC.
    folder: Option<PathBuf>,
}

pub struct ProjectsPage {
    workspace: WeakEntity<Workspace>,
    search: Entity<Editor>,
    recent_projects: Vec<RecentWorkspace>,
    git_states: HashMap<PathBuf, ProjectState>,
    requested_git_states: HashSet<PathBuf>,
    _run_subscriptions: Vec<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl ProjectsPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_some() {
            return;
        }
        let weak_workspace = cx.weak_entity();
        let fs = workspace.app_state().fs.clone();
        let projects_page = cx.new(|cx| {
            let search = cx.new(|cx| {
                let mut editor = Editor::single_line(window, cx);
                editor.set_placeholder_text("Search projects…", window, cx);
                editor
            });
            let database = WorkspaceDb::global(cx);
            cx.spawn(async move |this, cx| {
                let recent_projects = database.recent_project_workspaces(fs.as_ref()).await?;
                this.update(cx, |this: &mut Self, cx| {
                    this.recent_projects = recent_projects;
                    cx.notify();
                })
            })
            .detach_and_log_err(cx);
            let run_subscriptions = GitRuns::all(cx)
                .into_iter()
                .map(|run| {
                    cx.observe(&run, |this: &mut Self, run, cx| {
                        let folder = run.read(cx).path().to_path_buf();
                        this.requested_git_states.remove(&folder);
                        cx.notify();
                    })
                })
                .collect();
            Self {
                workspace: weak_workspace,
                _run_subscriptions: run_subscriptions,
                recent_projects: Vec::new(),
                git_states: HashMap::new(),
                requested_git_states: HashSet::new(),
                _subscriptions: vec![
                    cx.subscribe(&search, |_, _, event, cx| {
                        if matches!(event, EditorEvent::BufferEdited) {
                            cx.notify();
                        }
                    }),
                    cx.observe(&ThreadMetadataStore::global(cx), |_, _, cx| cx.notify()),
                ],
                search,
            }
        });
        workspace.show_page(projects_page, window, cx);
    }

    fn entry(
        key: ProjectGroupKey,
        paths: PathList,
        open_workspace: Option<&Entity<Workspace>>,
        is_open: bool,
        cx: &App,
    ) -> ProjectEntry {
        let folders = key
            .path_list()
            .ordered_paths()
            .map(|path| path.compact().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join(", ");
        let location = match key.host() {
            Some(host) => format!("{folders} ({})", host.display_name()),
            None => folders,
        };
        let branch = open_workspace.and_then(|workspace| {
            let repository = workspace
                .read(cx)
                .project()
                .read(cx)
                .active_repository(cx)?;
            let branch = repository.read(cx).branch.as_ref()?.name().to_string();
            Some(branch.into())
        });
        let thread_count = ThreadMetadataStore::global(cx)
            .read(cx)
            .entries_for_main_worktree_path(key.path_list(), key.host())
            .filter(|thread| !thread.is_draft())
            .count();
        let folder = match key.path_list().paths() {
            [folder] if key.host().is_none() => Some(folder.clone()),
            _ => None,
        };
        ProjectEntry {
            folder,
            name: key.display_name(&Default::default()),
            location: location.into(),
            is_open,
            branch,
            thread_count,
            key,
            paths,
        }
    }

    /// Open projects first, then the other recent ones.
    fn entries(&self, multi_workspace: &MultiWorkspace, cx: &App) -> Vec<ProjectEntry> {
        let open_keys = multi_workspace.project_group_keys();
        let open_entries = open_keys.iter().map(|key| {
            let workspace = multi_workspace.last_active_workspace_for_group(key, cx);
            Self::entry(
                key.clone(),
                key.path_list().clone(),
                workspace.as_ref(),
                true,
                cx,
            )
        });
        let recent_entries = self
            .recent_projects
            .iter()
            .filter(|recent| {
                let key = recent.project_group_key();
                !open_keys
                    .iter()
                    .any(|open_key| open_key.matches_identity(&key))
            })
            .map(|recent| {
                Self::entry(
                    recent.project_group_key(),
                    recent.paths.clone(),
                    None,
                    false,
                    cx,
                )
            });

        let query = self.search.read(cx).text(cx).trim().to_lowercase();
        open_entries
            .chain(recent_entries)
            .filter(|entry| {
                query.is_empty()
                    || entry.name.to_lowercase().contains(&query)
                    || entry.location.to_lowercase().contains(&query)
            })
            .collect()
    }

    fn open_project(
        &mut self,
        key: ProjectGroupKey,
        paths: PathList,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(multi_workspace) = window.root::<MultiWorkspace>().flatten() else {
            return;
        };
        self.workspace
            .update(cx, |workspace, cx| workspace.close_page(window, cx))
            .log_err();

        let open_workspace = multi_workspace
            .read(cx)
            .last_active_workspace_for_group(&key, cx);
        if let Some(workspace) = open_workspace {
            multi_workspace.update(cx, |multi_workspace, cx| {
                multi_workspace.activate(workspace.clone(), None, window, cx);
            });
            show_start_page_if_empty(&workspace, window, cx);
            return;
        }

        let paths = paths.paths().to_vec();
        let Some(host) = key.host().cloned() else {
            let open_task = multi_workspace.update(cx, |multi_workspace, cx| {
                multi_workspace.open_project(paths, OpenMode::Activate, window, cx)
            });
            window
                .spawn(cx, async move |cx| {
                    let workspace = open_task.await?;
                    cx.update(|window, cx| show_start_page_if_empty(&workspace, window, cx))
                })
                .detach_and_prompt_err("Failed to open project", window, cx, |_, _, _| None);
            return;
        };

        let mut host = host;
        if let RemoteConnectionOptions::Ssh(connection) = &mut host {
            RemoteSettings::get_global(cx).fill_connection_options_from_settings(connection);
        }
        let app_state = multi_workspace
            .read(cx)
            .workspace()
            .read(cx)
            .app_state()
            .clone();
        let open_options = OpenOptions {
            requesting_window: window.window_handle().downcast::<MultiWorkspace>(),
            ..Default::default()
        };
        window
            .spawn(cx, async move |cx| {
                open_remote_project(host, paths, app_state, open_options, cx).await
            })
            .detach_and_prompt_err("Failed to open project", window, cx, |_, _, _| None);
    }

    fn load_git_states(&mut self, entries: &[ProjectEntry], cx: &mut Context<Self>) {
        let folders = entries
            .iter()
            .filter_map(|entry| entry.folder.clone())
            .filter(|folder| self.requested_git_states.insert(folder.clone()))
            .collect::<Vec<_>>();
        if folders.is_empty() {
            return;
        }
        cx.spawn(async move |this, cx| {
            for folder in folders {
                let state = cx
                    .background_spawn({
                        let folder = folder.clone();
                        async move {
                            if !folder.is_dir() {
                                return None;
                            }
                            put_on_git::project_state(folder).await.log_err()
                        }
                    })
                    .await;
                let Some(state) = state else {
                    continue;
                };
                this.update(cx, |this, cx| {
                    this.git_states.insert(folder, state);
                    cx.notify();
                })?;
            }
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }

    fn render_git_state(
        &self,
        index: usize,
        folder: PathBuf,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement + use<>> {
        let run = GitRuns::get(&folder, cx);
        let run_label = run.as_ref().and_then(|run| match run.read(cx).state {
            RunState::Working => Some("Being put on Git…"),
            RunState::Stopped { .. } => Some("Stopped halfway"),
            RunState::Done(_) => None,
        });
        let button = |label: &'static str| {
            Button::new(("put-on-git", index), label).size(ButtonSize::Medium)
        };
        let (label, button, url) = if let Some(label) = run_label {
            (
                Some(label),
                button("Show").style(ButtonStyle::Outlined),
                None,
            )
        } else {
            match self.git_states.get(&folder)? {
                ProjectState::NoGit => (
                    Some("No Git yet"),
                    button("Put on Git").style(ButtonStyle::Tinted(TintColor::Accent)),
                    None,
                ),
                ProjectState::OnlyLocal { has_commits, .. } => (
                    Some("Git, only on this PC"),
                    button(if *has_commits {
                        "Put on GitHub"
                    } else {
                        "Put on Git"
                    })
                    .style(ButtonStyle::Outlined),
                    None,
                ),
                ProjectState::OnGitHub { url, .. } => (
                    None,
                    button("Open on GitHub").style(ButtonStyle::Outlined),
                    Some(url.clone()),
                ),
                ProjectState::InsideOther(_) | ProjectState::OtherRemote { .. } => return None,
            }
        };
        let workspace = self.workspace.clone();
        Some(
            h_flex()
                .flex_none()
                .gap_3()
                .children(
                    label.map(|label| Label::new(label).size(LabelSize::Small).color(Color::Muted)),
                )
                .child(button.on_click(move |_, window, cx| {
                    if let Some(url) = &url {
                        cx.open_url(url);
                        return;
                    }
                    workspace
                        .update(cx, |workspace, cx| {
                            PutOnGitPage::open(workspace, folder.clone(), window, cx)
                        })
                        .log_err();
                })),
        )
    }

    fn render_done(&self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        GitRuns::all(cx)
            .into_iter()
            .enumerate()
            .filter_map(|(index, run)| {
                let run = run.read(cx);
                let RunState::Done(outcome) = &run.state else {
                    return None;
                };
                let path = run.path().to_path_buf();
                let (title, description) = match (&outcome.url, run.is_private()) {
                    (Some(_), true) => (
                        format!("{} is on GitHub", run.name),
                        "Private. New work goes there when you commit and push in the Git panel.",
                    ),
                    (Some(_), false) => (
                        format!("{} is on GitHub", run.name),
                        "Public. New work goes there when you commit and push in the Git panel.",
                    ),
                    (None, _) => (
                        format!("{} is a Git folder now", run.name),
                        "Only on this PC. You can put it on GitHub later.",
                    ),
                };
                Some(
                    panel(
                        Icon::new(IconName::Check).color(Color::Success),
                        title,
                        description,
                        Button::new(("close-done", index), "Close")
                            .size(ButtonSize::Medium)
                            .style(ButtonStyle::Outlined)
                            .on_click(cx.listener(move |_, _, _, cx| {
                                GitRuns::remove(&path, cx);
                                cx.notify();
                            })),
                        cx,
                    )
                    .into_any_element(),
                )
            })
            .collect()
    }

    fn render_entry(
        &self,
        index: usize,
        entry: ProjectEntry,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let thread_label = match entry.thread_count {
            1 => "1 thread".to_string(),
            count => format!("{count} threads"),
        };
        let ProjectEntry {
            key,
            paths,
            name,
            location,
            is_open,
            branch,
            folder,
            ..
        } = entry;
        let branch = branch.or_else(|| match self.git_states.get(folder.as_ref()?)? {
            ProjectState::OnlyLocal { branch, .. }
            | ProjectState::OnGitHub { branch, .. }
            | ProjectState::OtherRemote { branch } => branch.clone().map(Into::into),
            ProjectState::NoGit | ProjectState::InsideOther(_) => None,
        });
        let git_state = folder.and_then(|folder| self.render_git_state(index, folder, cx));
        card(
            ("project", index),
            false,
            cx,
            cx.listener(move |this, _, window, cx| {
                this.open_project(key.clone(), paths.clone(), window, cx);
            }),
        )
        .w_full()
        .gap_3()
        .child(Icon::new(IconName::Folder).color(Color::Muted))
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    h_flex()
                        .gap_2()
                        .child(Label::new(name).truncate())
                        .when(is_open, |this| this.child(Chip::new("Open now"))),
                )
                .child(
                    Label::new(location)
                        .size(LabelSize::Small)
                        .color(Color::Muted)
                        .truncate(),
                ),
        )
        .children(branch.map(|branch| {
            h_flex()
                .gap_1()
                .child(
                    Icon::new(IconName::GitBranch)
                        .size(IconSize::Small)
                        .color(Color::Muted),
                )
                .child(
                    Label::new(branch)
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
        }))
        .child(
            Label::new(thread_label)
                .size(LabelSize::Small)
                .color(Color::Muted),
        )
        .children(git_state)
    }
}

fn show_start_page_if_empty(workspace: &Entity<Workspace>, window: &mut Window, cx: &mut App) {
    workspace.update(cx, |workspace, cx| {
        if workspace.items(cx).next().is_none() && !workspace.chat_fills_area(cx) {
            NewThreadPage::open(workspace, window, cx);
        }
    });
}

impl Focusable for ProjectsPage {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.search.focus_handle(cx)
    }
}

impl Render for ProjectsPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entries = window
            .root::<MultiWorkspace>()
            .flatten()
            .map(|multi_workspace| self.entries(multi_workspace.read(cx), cx))
            .unwrap_or_default();
        self.load_git_states(&entries, cx);
        let done = self.render_done(cx);
        let is_empty = entries.is_empty();
        let cards = entries
            .into_iter()
            .enumerate()
            .map(|(index, entry)| self.render_entry(index, entry, cx).into_any_element())
            .collect::<Vec<_>>();
        let action_button = |id: &'static str, label: &'static str| {
            Button::new(id, label)
                .style(ButtonStyle::Outlined)
                .size(ButtonSize::Medium)
        };

        page(
            "projects-page",
            PAGE_WIDTH,
            v_flex()
                .gap_4()
                .child(heading("Projects"))
                .child(
                    h_flex()
                        .gap_2()
                        .child(search_field(&self.search, cx))
                        .child(action_button("open-folder", "Open Folder…").on_click(
                            |_, window, cx| {
                                window.dispatch_action(Box::new(workspace::Open::DEFAULT), cx);
                            },
                        ))
                        .child(action_button("open-remote", "Open Remote…").on_click(
                            |_, window, cx| {
                                window.dispatch_action(
                                    Box::new(zed_actions::OpenRemote::default()),
                                    cx,
                                );
                            },
                        ))
                        .child(action_button("new-window", "New Window").on_click(
                            |_, window, cx| {
                                window.dispatch_action(Box::new(workspace::NewWindow), cx);
                            },
                        )),
                )
                .children(done)
                .child(v_flex().gap_2().children(cards))
                .when(is_empty, |this| {
                    this.child(Label::new("No projects found.").color(Color::Muted))
                }),
        )
    }
}
