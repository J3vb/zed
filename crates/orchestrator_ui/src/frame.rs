//! What stands around the chat of a coordinator or a task: the header, the
//! changes, and the tasks at the right.

use std::{collections::BTreeSet, path::Path, sync::Arc};

use agent_ui::{AgentPanel, AgentPanelEvent};
use anyhow::Context as _;
use editor::Editor;
use gpui::{
    AnyElement, App, Entity, Focusable as _, FontWeight, SharedString, Subscription, Task,
    UniformListScrollHandle, WeakEntity, Window, prelude::*, uniform_list,
};
use orchestrator::{Group, State, TaskId};
use pc_link::PcKind;
use ui::{ToggleButtonGroup, ToggleButtonGroupStyle, ToggleButtonSimple, prelude::*};
use workspace::{MultiWorkspace, Panel, Workspace, notifications::NotifyTaskExt as _};

use crate::{
    board::Act,
    changes::{Changes, Line, LineKind},
    manager::{Orchestrator, Shown, now},
    open,
    parts::{field, main_button, note, red_button, side_button, spinner},
    task_bar, task_list,
    task_setup::TaskSetupPage,
    words,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Page {
    Coordinator { project: String },
    Task(TaskId),
}

/// The changes of a task as they were at one moment.
struct Loaded {
    task: TaskId,
    changed: i64,
    changes: Option<Arc<Changes>>,
    error: Option<SharedString>,
    _task: Task<()>,
}

pub struct Frame {
    pub(crate) workspace: WeakEntity<Workspace>,
    panel: Entity<AgentPanel>,
    orchestrator: Entity<Orchestrator>,
    /// A task that is shown without a chat, because it has none here.
    without_chat: Option<TaskId>,
    /// The task that shows its changes in place of its chat.
    reviewing: Option<TaskId>,
    /// The person chose the chat of a task that is ready for review.
    reads_chat: Option<TaskId>,
    loaded: Option<Loaded>,
    selected_file: usize,
    lines: UniformListScrollHandle,
    /// The field under "What should change?".
    asking: Option<(TaskId, Entity<Editor>)>,
    /// Makes the next chat of the coordinator.
    fresh: Option<Task<()>>,
    writes_summary: bool,
    /// The page that stands in place of the chat of the coordinator.
    setup: Option<Entity<TaskSetupPage>>,
    closed: BTreeSet<Group>,
    shows_tasks: bool,
    /// The files at the right made room for the tasks.
    closed_files: bool,
    /// The project and session of the coordinator that is open.
    coordinator: Option<(String, String)>,
    _subscriptions: Vec<Subscription>,
}

impl Frame {
    pub fn new(
        workspace: &Entity<Workspace>,
        panel: Entity<AgentPanel>,
        orchestrator: Entity<Orchestrator>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let subscriptions = vec![
            cx.observe_in(workspace, window, |this, _, window, cx| {
                this.make_room(window, cx)
            }),
            cx.observe_in(&orchestrator, window, |this, _, window, cx| {
                this.follow_coordinator(window, cx);
                this.make_room(window, cx);
                cx.notify();
            }),
            cx.observe(&panel, |_, _, cx| cx.notify()),
            cx.subscribe_in(&panel, window, |this, _, event, window, cx| {
                if matches!(event, AgentPanelEvent::ActiveViewChanged) {
                    this.without_chat = None;
                    this.reviewing = None;
                    this.reads_chat = None;
                    this.asking = None;
                    this.setup = None;
                    this.make_room(window, cx);
                    cx.notify();
                }
            }),
        ];
        Self {
            workspace: workspace.downgrade(),
            panel,
            orchestrator,
            shows_tasks: false,
            closed_files: false,
            coordinator: None,
            without_chat: None,
            reviewing: None,
            reads_chat: None,
            loaded: None,
            selected_file: 0,
            lines: UniformListScrollHandle::new(),
            asking: None,
            setup: None,
            fresh: None,
            writes_summary: false,
            closed: BTreeSet::from([Group::Done]),
            _subscriptions: subscriptions,
        }
    }

    /// Both PCs can open a coordinator for the same project. Only one stays, and
    /// that can be the one of the other PC.
    fn follow_coordinator(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let page = self.page(cx);
        if let Some(Page::Coordinator { project }) = page {
            self.coordinator = self.open_session(cx).map(|(_, session)| (project, session));
            return;
        }
        let Some((project, session)) = self.coordinator.take() else {
            return;
        };
        let is_replaced = page.is_none()
            && self
                .open_session(cx)
                .is_some_and(|(_, open)| open == session)
            && Self::of_window(window, cx).is_some_and(|frame| frame == cx.entity());
        if is_replaced {
            self.open_coordinator(project, window, cx);
        }
    }

    fn open_session(&self, cx: &App) -> Option<(String, String)> {
        let thread = self.panel.read(cx).active_agent_thread(cx)?;
        let thread = thread.read(cx);
        Some((
            thread.connection().agent_id().to_string(),
            thread.session_id().0.to_string(),
        ))
    }

    fn page(&self, cx: &App) -> Option<Page> {
        if let Some(task) = self.without_chat {
            return Some(Page::Task(task));
        }
        let (agent, session) = self.open_session(cx)?;
        page_of_chat(self.orchestrator.read(cx), &agent, &session)
    }

    /// The tasks take the place of what is open at the right, until the person
    /// goes to something else.
    fn make_room(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let this = cx.weak_entity();
        window.defer(cx, move |window, cx| {
            this.update(cx, |this, cx| {
                let Some(workspace) = this.workspace.upgrade() else {
                    return;
                };
                let workspace = workspace.read(cx);
                let shows_tasks = workspace.chat_fills_area(cx)
                    && !workspace.has_page()
                    && this.page(cx).is_some();
                if this.shows_tasks == shows_tasks {
                    return;
                }
                this.shows_tasks = shows_tasks;
                let dock = workspace.right_dock().clone();
                let is_open = dock.read(cx).visible_panel().is_some_and(|panel| {
                    panel.persistent_name() != <AgentPanel as Panel>::persistent_name()
                });
                if shows_tasks && is_open {
                    this.closed_files = true;
                    dock.update(cx, |dock, cx| dock.set_open(false, window, cx));
                } else if !shows_tasks && std::mem::take(&mut this.closed_files) {
                    dock.update(cx, |dock, cx| dock.set_open(true, window, cx));
                }
            })
            .ok();
        });
    }

    pub(crate) fn is_coordinator_of(&self, project: &str, cx: &App) -> bool {
        matches!(self.page(cx), Some(Page::Coordinator { project: open }) if open == project)
    }

    pub(crate) fn toggle_group(&mut self, group: Group, cx: &mut Context<Self>) {
        if !self.closed.remove(&group) {
            self.closed.insert(group);
        }
        cx.notify();
    }

    pub(crate) fn open_task(&mut self, id: TaskId, window: &mut Window, cx: &mut Context<Self>) {
        let Some(shown) = self.orchestrator.read(cx).task(id, cx) else {
            return;
        };
        self.asking = None;
        self.setup = None;
        self.reads_chat = None;
        match shown.row.task.chat.filter(|chat| open::is_here(chat, cx)) {
            Some(chat) => {
                self.without_chat = None;
                let workspace = self.workspace.clone();
                // Opening another project changes this view as well.
                window.defer(cx, move |window, cx| {
                    open::open_chat(&chat, workspace, window, cx)
                });
            }
            None => self.without_chat = Some(id),
        }
        cx.notify();
    }

    pub(crate) fn open_new_task(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project(cx) else {
            return;
        };
        crate::new_task::open(
            self.orchestrator.clone(),
            project,
            &self.workspace,
            window,
            cx,
        );
    }

    /// The chat only knows that it is a coordinator while it is open.
    fn give_role(&self, project: String, cx: &mut Context<Self>) {
        let native = self
            .panel
            .read(cx)
            .active_conversation_view()
            .and_then(|view| view.read(cx).as_native_thread(cx));
        let Some(native) = native.filter(|native| !native.read(cx).has_role()) else {
            return;
        };
        let orchestrator = self.orchestrator.clone();
        cx.defer(move |cx| {
            crate::coordinator::give_role(&project, &native, &orchestrator, cx);
        });
    }

    fn project(&self, cx: &App) -> Option<String> {
        match self.page(cx)? {
            Page::Coordinator { project } => Some(project),
            Page::Task(id) => {
                let shown = self.orchestrator.read(cx).task(id, cx)?;
                Some(shown.row.task.project)
            }
        }
    }

    fn back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.without_chat = None;
        self.reviewing = None;
        cx.notify();
        let Some(project) = self.project(cx) else {
            return;
        };
        self.open_coordinator(project, window, cx);
    }

    fn open_coordinator(&self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.orchestrator.read(cx).project_folder(&project).ok();
        let workspace = self.workspace.clone();
        window.defer(cx, move |window, cx| {
            crate::coordinator::open(&project, folder, workspace, window, cx);
        });
    }

    fn open_setup(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let orchestrator = self.orchestrator.clone();
        let workspace = self.workspace.clone();
        self.setup =
            Some(cx.new(|cx| TaskSetupPage::new(orchestrator, project, workspace, window, cx)));
        cx.notify();
    }

    fn start_fresh(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        let view = self.panel.read(cx).active_conversation_view().cloned();
        let (Some(workspace), Some(view)) = (self.workspace.upgrade(), view) else {
            return;
        };
        let Some(old) = view.read(cx).root_thread(cx) else {
            return;
        };
        let native = view.read(cx).as_native_thread(cx);
        let model = native
            .as_ref()
            .and_then(|native| native.read(cx).model().cloned());
        let name = model
            .as_ref()
            .map_or_else(|| "The model".into(), |model| model.name().0.to_string());
        let answer = my_pcs_ui::question::ask(
            my_pcs_ui::question::Question {
                title: "Start a fresh Coordinator chat?".into(),
                text: format!(
                    "Your tasks stay as they are. {name} first writes a short summary, so the \
                     new chat knows what you decided. The old chat stays in your threads."
                )
                .into(),
                rows: Vec::new(),
                buttons: vec!["Start fresh".into(), "Start without summary".into()],
            },
            &workspace,
            window,
            cx,
        );
        let orchestrator = self.orchestrator.clone();
        self.fresh = Some(cx.spawn_in(window, async move |this, cx| {
            // Nothing comes when the person closes the question.
            let Ok(answer) = answer.await else {
                return;
            };
            this.update(cx, |this, cx| {
                this.writes_summary = true;
                cx.notify();
            })
            .ok();
            let result = async {
                old.update(cx, |old, cx| old.cancel(cx)).await?;
                let summary = if answer == 0 {
                    let model = model
                        .context("No model can write a summary now. You can start without one")?;
                    Some(crate::fresh::summarize(&old, model, cx).await?)
                } else {
                    None
                };
                let folder = orchestrator
                    .read_with(cx, |orchestrator, _| orchestrator.project_folder(&project))?;
                crate::fresh::start(&orchestrator, &project, folder, &view, summary, cx).await
            }
            .await;
            this.update(cx, |this, cx| {
                this.writes_summary = false;
                cx.notify();
            })
            .ok();
            if let Err(error) = result {
                workspace.update(cx, |workspace, cx| {
                    workspace.show_error(format!("{error:#}"), cx)
                });
            }
        }));
    }

    pub(crate) fn act(
        &mut self,
        id: TaskId,
        act: Act,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            act,
            Act::AskForChanges(_) | Act::FixConflicts | Act::Continue
        ) {
            self.reviewing = None;
        }
        self.orchestrator
            .update(cx, |orchestrator, cx| orchestrator.act(id, act, cx))
            .detach_and_notify_err(self.workspace.clone(), window, cx);
        cx.notify();
    }

    pub(crate) fn discard(&mut self, shown: &Shown, window: &mut Window, cx: &mut Context<Self>) {
        let Some(workspace) = self.workspace.upgrade() else {
            return;
        };
        let id = shown.row.task.id;
        let files = shown.row.task.files.len();
        let text = format!(
            "The changes in {} are deleted from the {}. You cannot undo this. \
             The chat of this task stays.",
            words::files(files),
            shown.pc.lowercase()
        );
        let answer = my_pcs_ui::question::ask(
            my_pcs_ui::question::Question {
                title: "Discard these changes?".into(),
                text: text.into(),
                rows: Vec::new(),
                buttons: vec!["Discard changes".into()],
            },
            &workspace,
            window,
            cx,
        );
        cx.spawn_in(window, async move |this, cx| {
            if answer.await.is_ok() {
                this.update_in(cx, |this, window, cx| {
                    this.act(id, Act::Discard, window, cx);
                })
                .ok();
            }
        })
        .detach();
    }

    /// The view around the chat in this window.
    pub(crate) fn of_window(window: &Window, cx: &App) -> Option<Entity<Self>> {
        let multi_workspace = window.root::<MultiWorkspace>().flatten()?;
        let workspace = multi_workspace.read(cx).workspace().read(cx);
        workspace.chat_frame()?.downcast().ok()
    }

    pub(crate) fn wait_for_laptop(&mut self, tasks: &[TaskId], cx: &mut Context<Self>) {
        self.orchestrator.update(cx, |orchestrator, cx| {
            orchestrator.wait_for_laptop(tasks, cx)
        });
    }

    pub(crate) fn push(
        &mut self,
        project: &str,
        pc: PcKind,
        is_wanted: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.orchestrator
            .update(cx, |orchestrator, cx| {
                orchestrator.push(project, pc, is_wanted, cx)
            })
            .detach_and_notify_err(self.workspace.clone(), window, cx);
    }

    pub(crate) fn show_changes(&mut self, id: TaskId, cx: &mut Context<Self>) {
        self.reviewing = Some(id);
        self.reads_chat = None;
        cx.notify();
    }

    pub(crate) fn ask_for_changes(
        &mut self,
        id: TaskId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let editor = cx.new(|cx| {
            let mut editor = Editor::auto_height(2, 8, window, cx);
            editor.set_placeholder_text("For example: also add a test", window, cx);
            editor
        });
        window.focus(&editor.read(cx).focus_handle(cx), cx);
        self.asking = Some((id, editor));
        cx.notify();
    }

    fn send_changes(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((id, editor)) = &self.asking else {
            return;
        };
        let id = *id;
        let message = editor.read(cx).text(cx).trim().to_string();
        if message.is_empty() {
            return;
        }
        self.asking = None;
        self.act(id, Act::AskForChanges(message), window, cx);
    }

    pub(crate) fn is_asking(&self, id: TaskId) -> bool {
        self.asking.as_ref().is_some_and(|(task, _)| *task == id)
    }

    fn load_changes(&mut self, shown: &Shown, cx: &mut Context<Self>) {
        let task = &shown.row.task;
        let (id, changed) = (task.id, task.changed);
        let is_loaded = self
            .loaded
            .as_ref()
            .is_some_and(|loaded| loaded.task == id && loaded.changed == changed);
        if is_loaded || shown.off_since.is_some() {
            return;
        }
        let before = self
            .loaded
            .take()
            .filter(|loaded| loaded.task == id)
            .and_then(|loaded| loaded.changes);
        if before.is_none() {
            self.selected_file = 0;
        }
        let loading = self
            .orchestrator
            .update(cx, |orchestrator, cx| orchestrator.changes(id, cx));
        let task = cx.spawn(async move |this, cx| {
            let changes = match loading.await {
                Ok(text) => Ok(cx
                    .background_spawn(async move { Changes::read(&text) })
                    .await),
                Err(error) => Err(format!("{error:#}")),
            };
            this.update(cx, |this, cx| {
                if let Some(loaded) = &mut this.loaded
                    && loaded.task == id
                {
                    match changes {
                        Ok(changes) => loaded.changes = Some(Arc::new(changes)),
                        Err(error) => loaded.error = Some(error.into()),
                    }
                    cx.notify();
                }
            })
            .ok();
        });
        self.loaded = Some(Loaded {
            task: id,
            changed,
            changes: before,
            error: None,
            _task: task,
        });
    }

    /// Whether the changes take the place of the chat.
    fn shows_changes(&self, shown: &Shown) -> bool {
        let id = shown.row.task.id;
        shown.row.task.worktree.is_some()
            && self.reads_chat != Some(id)
            && (self.reviewing == Some(id) || matches!(shown.row.task.state, State::Review { .. }))
    }

    fn header(&self, page: &Page, shown: Option<&Shown>, cx: &Context<Self>) -> Div {
        let title = match shown {
            None if self.setup.is_some() => {
                let project = self.project(cx).unwrap_or_default();
                h_flex()
                    .gap_1p5()
                    .child(
                        IconButton::new("close-setup", IconName::ArrowLeft)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.setup = None;
                                cx.notify();
                            })),
                    )
                    .child(Label::new(self.project_name(&project, cx)).color(Color::Muted))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(Label::new("Task setup"))
            }
            None => h_flex().child(Label::new("Coordinator")),
            Some(shown) => {
                let name = self.project_name(&shown.row.task.project, cx);
                h_flex()
                    .min_w_0()
                    .gap_1p5()
                    .child(
                        IconButton::new("back", IconName::ArrowLeft)
                            .icon_size(IconSize::Small)
                            .icon_color(Color::Muted)
                            .on_click(cx.listener(|this, _, window, cx| this.back(window, cx))),
                    )
                    .child(Label::new(name).color(Color::Muted))
                    .child(
                        Icon::new(IconName::ChevronRight)
                            .size(IconSize::XSmall)
                            .color(Color::Muted),
                    )
                    .child(Label::new(shown.row.task.title.clone()).truncate())
            }
        };
        let actions = shown.map(|shown| {
            let id = shown.row.task.id;
            let is_working = shown.row.task.is_working() && shown.off_since.is_none();
            let has_changes = shown.row.task.worktree.is_some()
                && !matches!(shown.row.task.state, State::Working { .. } | State::Done(_));
            h_flex()
                .flex_none()
                .gap_2()
                .children(words::status(shown, now()).map(note))
                .when(is_working, |this| {
                    this.child(red_button("stop-task", "Stop").on_click(
                        cx.listener(move |this, _, window, cx| this.act(id, Act::Stop, window, cx)),
                    ))
                })
                .when(has_changes, |this| {
                    let chat = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.reads_chat = Some(id);
                        this.reviewing = None;
                        cx.notify();
                    });
                    let changes = cx.listener(move |this, _: &gpui::ClickEvent, _, cx| {
                        this.show_changes(id, cx);
                    });
                    this.child(
                        ToggleButtonGroup::single_row(
                            "chat-or-changes",
                            [
                                ToggleButtonSimple::new("Chat", chat),
                                ToggleButtonSimple::new("Changes", changes),
                            ],
                        )
                        .selected_index(usize::from(self.shows_changes(shown)))
                        .style(ToggleButtonGroupStyle::Outlined)
                        .auto_width(),
                    )
                })
        });
        let buttons = match page {
            Page::Coordinator { project } if self.setup.is_none() => {
                let (setup, fresh) = (project.clone(), project.clone());
                Some(
                    h_flex()
                        .flex_none()
                        .gap_2()
                        .child(
                            side_button("task-setup", "Task setup").on_click(cx.listener(
                                move |this, _, window, cx| {
                                    this.open_setup(setup.clone(), window, cx)
                                },
                            )),
                        )
                        .child(if self.writes_summary {
                            h_flex()
                                .gap_2()
                                .child(spinner(cx))
                                .child(note("Starting a fresh chat"))
                                .child(side_button("stop-fresh", "Stop").on_click(cx.listener(
                                    |this, _, _, cx| {
                                        this.fresh = None;
                                        this.writes_summary = false;
                                        cx.notify();
                                    },
                                )))
                                .into_any_element()
                        } else {
                            side_button("start-fresh", "Start fresh")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.start_fresh(fresh.clone(), window, cx)
                                }))
                                .into_any_element()
                        }),
                )
            }
            _ => None,
        };
        let is_task = matches!(page, Page::Task(_)) || self.setup.is_some();
        h_flex()
            .flex_none()
            .h(px(44.))
            .pl(if is_task { px(24.) } else { px(32.) })
            .pr_4()
            .gap_4()
            .justify_between()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(title)
            .children(actions)
            .children(buttons)
    }

    fn project_name(&self, project: &str, cx: &App) -> SharedString {
        self.orchestrator.read(cx).project_name(project)
    }

    fn review(&mut self, shown: &Shown, cx: &mut Context<Self>) -> AnyElement {
        self.load_changes(shown, cx);
        let colors = cx.theme().colors();
        let task = &shown.row.task;
        let (tests_icon, tests_color, tests) = match (&task.check, &task.tests) {
            (Some(check), _) if check.passed => (
                IconName::Check,
                Color::Success,
                crate::check::passed(check, shown.pc.lowercase()),
            ),
            (Some(check), _) => (
                IconName::XCircle,
                Color::Error,
                crate::check::passed(check, shown.pc.lowercase()),
            ),
            (None, None) => (
                IconName::Info,
                Color::Muted,
                "No tests were run".to_string(),
            ),
            (None, Some(tests)) if tests.failed > 0 => (
                IconName::XCircle,
                Color::Error,
                tests.label(shown.pc.lowercase()),
            ),
            (None, Some(tests)) => (
                IconName::Check,
                Color::Success,
                tests.label(shown.pc.lowercase()),
            ),
        };
        let summary = task.summary.clone().unwrap_or_else(|| task.title.clone());
        let loaded = self.loaded.as_ref().filter(|loaded| loaded.task == task.id);
        let changes = loaded.and_then(|loaded| loaded.changes.clone());
        let message = match (&changes, loaded.and_then(|loaded| loaded.error.clone())) {
            (_, Some(error)) => Some(error),
            (None, None) if shown.off_since.is_some() => Some(
                format!(
                    "You can read the changes when the {} is on",
                    shown.pc.lowercase()
                )
                .into(),
            ),
            (None, None) => Some("Reading the changes".into()),
            (Some(changes), None) if changes.files.is_empty() => Some("Nothing was changed".into()),
            _ => None,
        };
        let files = changes
            .iter()
            .flat_map(|changes| changes.files.iter().enumerate())
            .map(|(index, file)| {
                let line = file.line;
                let name = Path::new(&file.path)
                    .file_name()
                    .map_or_else(|| file.path.clone(), |name| name.to_string_lossy().into());
                h_flex()
                    .id(("file", index))
                    .flex_none()
                    .h_8()
                    .px_3()
                    .gap_2()
                    .justify_between()
                    .cursor_pointer()
                    .hover(|this| this.bg(colors.element_hover))
                    .when(index == self.selected_file, |this| {
                        this.bg(colors.element_selected)
                    })
                    .child(Label::new(name).truncate())
                    .child(counts(file.added, file.removed, cx))
                    .tooltip(ui::Tooltip::text(file.path.clone()))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.selected_file = index;
                        this.lines
                            .scroll_to_item_strict(line, gpui::ScrollStrategy::Top);
                        cx.notify();
                    }))
            })
            .collect::<Vec<_>>();
        let count = changes
            .as_ref()
            .filter(|changes| !changes.is_cut_off)
            .map_or(task.files.len(), |changes| changes.files.len());
        let lines = changes.filter(|_| message.is_none()).map(|changes| {
            uniform_list("changes", changes.lines.len(), move |range, _, cx| {
                changes
                    .lines
                    .get(range)
                    .unwrap_or_default()
                    .iter()
                    .map(|line| code_line(line, &changes, cx))
                    .collect()
            })
            .size_full()
            .track_scroll(&self.lines)
        });
        let id = task.id;
        let asking = self.asking.as_ref().filter(|(task, _)| *task == id);
        let ask = asking.map(|(_, editor)| {
            let model = task
                .model
                .as_ref()
                .map_or("The model", |model| model.name.as_str());
            v_flex()
                .flex_none()
                .px_8()
                .py_4()
                .gap_3()
                .border_t_1()
                .border_color(colors.border)
                .on_action(
                    cx.listener(|this, _: &menu::Confirm, window, cx| {
                        this.send_changes(window, cx)
                    }),
                )
                .child(Label::new("What should change?").weight(FontWeight::SEMIBOLD))
                .child(field(cx).child(editor.clone()))
                .child(
                    h_flex()
                        .justify_between()
                        .child(note(format!(
                            "{model} goes on with this task on the {}.",
                            shown.pc.lowercase()
                        )))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(side_button("cancel-changes", "Cancel").on_click(
                                    cx.listener(|this, _, _, cx| {
                                        this.asking = None;
                                        cx.notify();
                                    }),
                                ))
                                .child(main_button("send-changes", "Send").on_click(cx.listener(
                                    |this, _, window, cx| this.send_changes(window, cx),
                                ))),
                        ),
                )
        });
        v_flex()
            .flex_1()
            .min_h_0()
            .child(
                v_flex()
                    .flex_none()
                    .px_8()
                    .py_3()
                    .gap_1()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(Label::new(summary))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Icon::new(tests_icon)
                                    .size(IconSize::Small)
                                    .color(tests_color),
                            )
                            .child(note(tests)),
                    ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .child(
                        v_flex()
                            .id("changed-files")
                            .w(px(208.))
                            .flex_none()
                            .h_full()
                            .overflow_y_scroll()
                            .border_r_1()
                            .border_color(colors.border)
                            .child(
                                h_flex()
                                    .flex_none()
                                    .h_9()
                                    .px_3()
                                    .child(note(format!("{} changed", words::files(count)))),
                            )
                            .children(files),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .overflow_hidden()
                            .bg(colors.editor_background)
                            .children(message.map(|message| div().p_4().child(note(message))))
                            .children(lines),
                    ),
            )
            .children(ask)
            .into_any_element()
    }

    /// For a task that has no chat on this PC.
    fn about(&self, shown: &Shown, cx: &App) -> AnyElement {
        let local_model = self.orchestrator.read(cx).local_model_name(cx);
        v_flex()
            .id("about-task")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px_8()
            .py_6()
            .gap_4()
            .child(
                v_flex()
                    .gap_1()
                    .child(Label::new("Task").weight(FontWeight::SEMIBOLD))
                    .child(Label::new(shown.row.task.prompt.clone())),
            )
            .child(note(words::line(shown, local_model.as_deref(), now())))
            .into_any_element()
    }
}

fn counts(added: u32, removed: u32, cx: &App) -> Div {
    let count = |text: String, color| {
        Label::new(text)
            .size(LabelSize::Small)
            .color(color)
            .buffer_font(cx)
    };
    h_flex()
        .flex_none()
        .gap_1()
        .child(count(format!("+{added}"), Color::Created))
        .child(count(format!("-{removed}"), Color::Deleted))
}

fn code_line(line: &Line, changes: &Changes, cx: &App) -> Div {
    let colors = cx.theme().colors();
    let row = h_flex().w_full().h(px(24.)).gap_2();
    match line.kind {
        LineKind::File => {
            let file = changes.files.iter().find(|file| file.path == line.text);
            return row
                .px_3()
                .justify_between()
                .bg(colors.editor_subheader_background)
                .child(Label::new(line.text.clone()).buffer_font(cx).truncate())
                .children(file.map(|file| counts(file.added, file.removed, cx)));
        }
        LineKind::Gap => return row.pl(px(84.)).child(note("...")),
        LineKind::Remark => return row.px_3().child(note(line.text.clone())),
        LineKind::Same | LineKind::Added | LineKind::Removed => {}
    }
    let status = cx.theme().status();
    let (sign, background) = match line.kind {
        LineKind::Added => ("+", Some(status.created_background)),
        LineKind::Removed => ("-", Some(status.deleted_background)),
        _ => (" ", None),
    };
    let number = |number: Option<u32>| {
        h_flex().flex_none().w_8().justify_end().child(
            Label::new(number.map(|number| number.to_string()).unwrap_or_default())
                .size(LabelSize::Small)
                .color(Color::Muted)
                .buffer_font(cx),
        )
    };
    row.when_some(background, |this, background| this.bg(background))
        .child(number(line.old))
        .child(number(line.new))
        .child(Label::new(sign).color(Color::Muted).buffer_font(cx))
        .child(
            div().flex_1().min_w_0().child(
                // Normal spaces at the start of a line are not drawn.
                Label::new(line.text.replace(' ', "\u{a0}"))
                    .buffer_font(cx)
                    .single_line(),
            ),
        )
}

pub(crate) fn page_of_chat(
    orchestrator: &Orchestrator,
    agent: &str,
    session: &str,
) -> Option<Page> {
    if let Some(project) = orchestrator.project_of_coordinator(agent, session) {
        return Some(Page::Coordinator {
            project: project.into(),
        });
    }
    orchestrator.task_of_chat(agent, session).map(Page::Task)
}

impl Render for Frame {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page(cx);
        self.panel
            .update(cx, |panel, cx| panel.set_toolbar_hidden(page.is_some(), cx));
        let Some(page) = page else {
            return div().size_full().child(self.panel.clone());
        };
        let shown = match &page {
            Page::Coordinator { .. } => None,
            Page::Task(id) => match self.orchestrator.read(cx).task(*id, cx) {
                Some(shown) => Some(shown),
                None => return div().size_full().child(self.panel.clone()),
            },
        };
        if let Page::Coordinator { project } = &page {
            self.give_role(project.clone(), cx);
        }
        let project = match (&page, &shown) {
            (Page::Coordinator { project }, _) => project.clone(),
            (_, Some(shown)) => shown.row.task.project.clone(),
            _ => String::new(),
        };
        let header = self.header(&page, shown.as_ref(), cx);
        let content = match &shown {
            Some(shown) if self.shows_changes(shown) => {
                let review = self.review(shown, cx);
                let bar = task_bar::for_task(self, shown, cx);
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .child(review)
                    .children(bar)
                    .into_any_element()
            }
            Some(shown) if self.without_chat == Some(shown.row.task.id) => v_flex()
                .flex_1()
                .min_h_0()
                .child(self.about(shown, cx))
                .children(task_bar::for_task(self, shown, cx))
                .into_any_element(),
            None if self.setup.is_some() => div()
                .flex_1()
                .min_h_0()
                .children(self.setup.clone())
                .into_any_element(),
            // The bars of a chat are above its message field.
            _ => div()
                .flex_1()
                .min_h_0()
                .child(self.panel.clone())
                .into_any_element(),
        };
        let open_task = shown.as_ref().map(|shown| shown.row.task.id);
        let list = task_list::render(
            self.orchestrator.read(cx),
            &project,
            open_task,
            &self.closed,
            cx,
        );
        h_flex()
            .size_full()
            .items_start()
            .bg(cx.theme().colors().panel_background)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .child(header)
                    .child(content),
            )
            .child(list)
    }
}
