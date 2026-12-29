use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

use anyhow::Result;
use editor::Editor;
use gpui::{
    App, AppContext as _, Entity, FocusHandle, Focusable, ScrollHandle, Task, WeakEntity, Window,
    prelude::*,
};
use personal_network::coordinator::{
    Archive, Board, Choice, Operation, Prompt, PromptKind, Report, Section, TaskKind, View,
};
use personal_network_ui::coordinator::Entry;
use personal_orchestrator_host::{Host, refresh_plans};
use ui::prelude::*;
use util::ResultExt as _;
use uuid::Uuid;
use workspace::Workspace;

use crate::UsagePage;

pub struct ProjectChat {
    pub(crate) entry: Entry,
    pub(crate) workspace: WeakEntity<Workspace>,
    pub(crate) board: Board,
    pub(crate) selected: Option<Uuid>,
    pub(crate) collapsed: BTreeSet<Section>,
    pub(crate) composer: Entity<Editor>,
    pub(crate) creating: Option<TaskKind>,
    pub(crate) answering: Option<Prompt>,
    pub(crate) sending: bool,
    pub(crate) error: Option<String>,
    pub(crate) connection_error: Option<String>,
    pub(crate) history: Vec<u64>,
    pub(crate) pages: Archive,
    pub(crate) scroll: ScrollHandle,
    drafts: BTreeMap<(Option<Uuid>, bool), String>,
    loading: bool,
    dirty: bool,
    connected: bool,
    generation: u64,
    request: Option<(Uuid, Operation)>,
}

impl ProjectChat {
    pub fn open(
        workspace: &mut Workspace,
        entry: Entry,
        window: &mut Window,
        cx: &mut Context<Workspace>,
    ) {
        if let Some(page) = workspace.page::<Self>()
            && page.read(cx).entry == entry
        {
            window.defer(cx, move |window, cx| {
                page.update(cx, |page, cx| page.select(None, None, window, cx));
            });
            return;
        }
        let workspace_handle = cx.weak_entity();
        let page = cx.new(|cx| Self::new(entry, workspace_handle, window, cx));
        workspace.show_page(page, window, cx);
    }

    fn new(
        entry: Entry,
        workspace: WeakEntity<Workspace>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let composer = cx.new(|cx| {
            let mut editor = Editor::auto_height(2, 8, window, cx);
            editor.set_placeholder_text("Give a task or ask a question", window, cx);
            editor.set_show_indent_guides(false, cx);
            editor.set_soft_wrap();
            editor
        });
        cx.observe(&composer, |_, _, cx| cx.notify()).detach();
        if !entry.remote
            && let Some(host) = Host::get(cx)
        {
            cx.observe(&host, |state, host, cx| {
                state.error.clone_from(&host.read(cx).error);
                if state.connected {
                    state.refresh(cx);
                }
            })
            .detach();
        }
        let interval = if entry.remote { 1 } else { 30 };
        cx.spawn(async move |entity, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(interval))
                    .await;
                if entity
                    .update(cx, |page, cx| {
                        if page.connected {
                            page.refresh(cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
        let page = Self {
            entry,
            workspace,
            composer,
            board: Board::default(),
            selected: None,
            collapsed: BTreeSet::from([Section::Done]),
            creating: None,
            answering: None,
            sending: false,
            error: None,
            connection_error: None,
            history: Vec::new(),
            pages: Archive::default(),
            scroll: ScrollHandle::new(),
            drafts: BTreeMap::new(),
            loading: false,
            dirty: false,
            connected: false,
            generation: 0,
            request: None,
        };
        // Open after the workspace update. Discovering projects reads all open workspaces.
        cx.defer_in(window, |page, _, cx| page.connect(cx));
        page
    }

    pub(crate) fn connect(&mut self, cx: &mut Context<Self>) {
        let task = self.entry.open(cx);
        cx.spawn(async move |page, cx| {
            let result = task.await;
            page.update(cx, |page, cx| {
                match result {
                    Ok(()) => {
                        page.connected = true;
                        page.refresh(cx);
                    }
                    Err(error) => page.connection_error = Some(error.to_string()),
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    pub(crate) fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.dirty = true;
            return;
        }
        if !self.entry.remote {
            refresh_plans(cx).detach()
        }
        self.loading = true;
        let generation = self.generation;
        let task = self.entry.read(
            View::Chat {
                task: self.selected,
                before: self.history.last().copied(),
                pages: self.pages,
            },
            cx,
        );
        cx.spawn(async move |page, cx| {
            let report = task.await;
            page.update(cx, |page, cx| {
                page.loading = false;
                if page.generation == generation {
                    match report {
                        Ok(Report::Chat(board)) => {
                            let old = page.connection_error.take();
                            if page.board != board || old.is_some() {
                                if page.board.lines.last() != board.lines.last()
                                    && page.history.is_empty()
                                    && (page.scroll.offset().y + page.scroll.max_offset().y
                                        < px(60.)
                                        || page.board.lines.is_empty())
                                {
                                    page.scroll.scroll_to_bottom();
                                }
                                if let Some(prompt) = &page.answering
                                    && !board.prompts.contains(prompt)
                                {
                                    page.answering = None;
                                }
                                page.pages = board.pages;
                                page.board = board;
                                cx.notify();
                            }
                        }
                        Err(error) => {
                            page.connection_error = Some(error.to_string());
                            cx.notify();
                        }
                        _ => {
                            page.connection_error = Some("Unexpected project reply".into());
                            cx.notify();
                        }
                    }
                    if page.connection_error.is_some() {
                        page.board = Board::default();
                        page.answering = None;
                    }
                }
                if std::mem::take(&mut page.dirty) {
                    page.refresh(cx);
                }
            })
            .log_err();
        })
        .detach();
    }

    pub(crate) fn select(
        &mut self,
        task: Option<Uuid>,
        creating: Option<TaskKind>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let current = (self.selected, self.creating.is_some());
        let draft = self.composer.read(cx).text(cx);
        if !draft.is_empty() {
            self.drafts.insert(current, draft);
        } else {
            self.drafts.remove(&current);
        }
        self.selected = task;
        self.creating = creating;
        self.answering = None;
        self.error = None;
        self.history.clear();
        let text = self
            .drafts
            .remove(&(task, creating.is_some()))
            .unwrap_or_default();
        let placeholder = match (task, creating) {
            (_, Some(_)) => "Describe the new task",
            (Some(_), _) => "Message this task",
            _ => "Give a task or ask a question",
        };
        self.composer.update(cx, |editor, cx| {
            editor.set_text(text, window, cx);
            editor.set_placeholder_text(placeholder, window, cx);
        });
        window.focus(&self.composer.focus_handle(cx), cx);
        self.reload(cx);
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.board.lines.clear();
        self.board.prompts.clear();
        self.scroll.scroll_to_bottom();
        self.refresh(cx);
        cx.notify();
    }

    pub(crate) fn send(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.composer.read(cx).text(cx);
        if text.trim().is_empty()
            || self.sending
            || !self.connected
            || self.connection_error.is_some()
        {
            return;
        }
        let answering = self.answering.as_ref().or_else(|| {
            self.board.prompts.iter().find(|prompt| {
                Some(prompt.task) == self.selected && prompt.kind == PromptKind::Input
            })
        });
        let operation = if let Some(prompt) = answering {
            let choice = if prompt.kind == PromptKind::Unknown {
                Choice::AlreadyDone(text)
            } else {
                Choice::Text(text)
            };
            Operation::Answer {
                task: prompt.task,
                question: prompt.id,
                choice,
            }
        } else if let Some(kind) = self.creating {
            Operation::NewTask { kind, text }
        } else if let Some(task) = self.selected {
            Operation::FollowUp { task, text }
        } else {
            Operation::Start { text }
        };
        self.submit(operation, true, window, cx);
    }

    pub(crate) fn submit(
        &mut self,
        operation: Operation,
        clear: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.sending {
            return;
        }
        let id = self
            .request
            .as_ref()
            .filter(|(_, pending)| pending == &operation)
            .map(|(id, _)| *id)
            .unwrap_or_else(Uuid::new_v4);
        self.request = Some((id, operation.clone()));
        let action = self.entry.send(id, operation, cx);
        self.finish(action, clear, window, cx);
    }

    pub(crate) fn finish(
        &mut self,
        action: Task<Result<()>>,
        clear: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.sending = true;
        self.error = None;
        let draft = self.composer.read(cx).text(cx);
        let source = (self.selected, self.creating.is_some());
        cx.notify();
        cx.spawn_in(window, async move |page, cx| {
            let result = action.await;
            page.update_in(cx, |page, window, cx| {
                page.sending = false;
                match result {
                    Ok(()) => {
                        page.request = None;
                        if clear
                            && source == (page.selected, page.creating.is_some())
                            && page.composer.read(cx).text(cx) == draft
                        {
                            page.composer
                                .update(cx, |editor, cx| editor.set_text("", window, cx));
                            page.answering = None;
                            if page.creating.is_some() {
                                page.select(None, None, window, cx);
                            }
                        } else if clear && page.drafts.get(&source) == Some(&draft) {
                            page.drafts.remove(&source);
                        }
                        page.history.clear();
                        page.scroll.scroll_to_bottom();
                    }
                    Err(error) => page.error = Some(error.to_string()),
                }
                page.refresh(cx);
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }

    pub(crate) fn open_usage(&self, window: &mut Window, cx: &mut Context<Self>) {
        let entry = self.entry.clone();
        let workspace = self.workspace.clone();
        cx.defer_in(window, move |_, window, cx| {
            workspace
                .update(cx, |workspace, cx| {
                    UsagePage::open_for(workspace, Some(entry), window, cx);
                })
                .log_err();
        });
    }
}

impl Focusable for ProjectChat {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.composer.focus_handle(cx)
    }
}

impl Render for ProjectChat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let center = self.conversation(window, cx);
        let tasks = self.tasks(cx);
        let width = (window.viewport_size().width * 0.255).clamp(px(245.), px(420.));
        h_flex()
            .debug_selector(|| "coordinator-chat".into())
            .size_full()
            .items_stretch()
            .bg(cx.theme().colors().editor_background)
            .child(v_flex().min_w_0().flex_1().h_full().child(center))
            .child(
                v_flex()
                    .w(width)
                    .h_full()
                    .flex_none()
                    .border_l_1()
                    .border_color(cx.theme().colors().border)
                    .bg(cx.theme().colors().panel_background)
                    .child(tasks),
            )
    }
}
