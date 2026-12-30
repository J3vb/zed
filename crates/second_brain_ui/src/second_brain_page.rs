use std::path::PathBuf;

use anyhow::Result;
use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Render, Subscription, Task,
    Window, prelude::*,
};
use markdown::Markdown;
use second_brain::{
    AgentWrite, AgentWriteStatus, ListNotesQuery, NoteDocument, NoteSummary, ProjectInfo,
    ProjectScope, SearchHit, SearchNotesQuery, SyncState, SyncStatus, WorkspaceProject,
    note_sync::ConflictTexts,
};
use ui::{Callout, Indicator, Severity, TintColor, Tooltip, prelude::*};
use util::paths::PathExt as _;
use workspace::Workspace;

use crate::{
    note_editor::{Draft, NoteEditor, NoteTarget},
    notes_tab::relative_time,
    pc_notes::other_pc,
    pc_views::Moving,
    store::{OpenedBrain, SecondBrainStore, StoreEvent},
};

pub(crate) const MAX_LISTED_NOTES: usize = 500;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Tab {
    Notes,
    AgentWrites,
}

#[derive(Clone, PartialEq)]
pub(crate) enum Filter {
    All,
    Shared,
    /// A project, together with the shared notes.
    Project(String),
}

pub struct SecondBrainPage {
    pub(crate) store: Entity<SecondBrainStore>,
    pub(crate) focus_handle: FocusHandle,
    pub(crate) search: Entity<Editor>,
    pub(crate) tab: Tab,
    /// `None` until the project of the open folder is known.
    pub(crate) filter: Option<Filter>,
    pub(crate) data: PageData,
    pub(crate) selected_path: Option<String>,
    pub(crate) body: Entity<Markdown>,
    pub(crate) editor: Option<NoteEditor>,
    pub(crate) error: Option<SharedString>,
    loaded: bool,
    workspace_folder: Option<PathBuf>,
    pub(crate) setup_folder: PathBuf,
    pub(crate) moving: Moving,
    reload_task: Task<()>,
    _subscriptions: Vec<Subscription>,
}

/// Everything the page reads from disk, replaced as a whole.
#[derive(Default)]
pub(crate) struct PageData {
    pub(crate) projects: Vec<ProjectInfo>,
    pub(crate) workspace_project: Option<WorkspaceProject>,
    pub(crate) notes: Vec<NoteSummary>,
    /// The results, when something is typed in the search field.
    pub(crate) hits: Option<(String, Vec<SearchHit>)>,
    pub(crate) document: Option<NoteDocument>,
    /// Both versions, when the note was changed on both PCs.
    pub(crate) conflict: Option<ConflictTexts>,
    pub(crate) agent_writes: Vec<AgentWrite>,
}

struct LoadRequest {
    workspace_folder: Option<PathBuf>,
    filter: Option<Filter>,
    query: String,
    selected_path: Option<String>,
}

fn load(opened: &OpenedBrain, request: LoadRequest) -> Result<(Filter, PageData)> {
    let brain = &opened.brain;
    let projects = brain.list_projects()?;
    let workspace_project = match &request.workspace_folder {
        Some(folder) => brain.workspace_project(folder)?,
        None => None,
    };
    let filter = request.filter.unwrap_or_else(|| match &workspace_project {
        Some(project) if project.exists => Filter::Project(project.slug.clone()),
        _ => Filter::All,
    });
    let (scope, active_project) = match &filter {
        Filter::All => (ProjectScope::All, None),
        Filter::Shared => (ProjectScope::Shared, None),
        Filter::Project(slug) => (ProjectScope::Current, Some(slug.clone())),
    };
    let notes = brain.list_notes(ListNotesQuery {
        scope: Some(scope.clone()),
        active_project: active_project.clone(),
        limit: Some(MAX_LISTED_NOTES),
        ..Default::default()
    })?;
    let hits = if request.query.is_empty() {
        None
    } else {
        let hits = brain.search_notes(SearchNotesQuery {
            query: request.query.clone(),
            scope: Some(scope),
            active_project,
            limit: Some(50),
            ..Default::default()
        })?;
        Some((request.query, hits))
    };

    let first_path = match &hits {
        Some((_, hits)) => hits.first().map(|hit| hit.path.clone()),
        None => notes.first().map(|note| note.path.clone()),
    };
    // The selected note can be gone, or not be readable as a note.
    let document = request
        .selected_path
        .and_then(|path| brain.read_note(&path, None).ok())
        .or_else(|| first_path.and_then(|path| brain.read_note(&path, None).ok()));
    let conflict = match &document {
        Some(document) => opened.note_sync.conflict(&document.path)?,
        None => None,
    };
    Ok((
        filter,
        PageData {
            projects,
            workspace_project,
            notes,
            hits,
            document,
            conflict,
            agent_writes: opened.agent_writes.list()?,
        },
    ))
}

impl SecondBrainPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if let Some(page) = workspace.page::<Self>() {
            let note =
                SecondBrainStore::global(cx).update(cx, |store, _| store.note_to_show.take());
            if let Some(note) = note {
                page.update(cx, |page, cx| page.select_note(note, cx));
            }
            return;
        }
        let project = workspace.project().read(cx);
        let workspace_folder = project
            .is_local()
            .then(|| project.visible_worktrees(cx).next())
            .flatten()
            .map(|worktree| worktree.read(cx).abs_path().to_path_buf());
        let page = cx.new(|cx| Self::new(workspace_folder, window, cx));
        workspace.show_page(page, window, cx);
    }

    fn new(workspace_folder: Option<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let store = SecondBrainStore::global(cx);
        let search = cx.new(|cx| {
            let mut editor = Editor::single_line(window, cx);
            editor.set_placeholder_text("Search notes…", window, cx);
            editor
        });
        let draft = store.read(cx).draft.clone();
        let mut this = Self {
            focus_handle: cx.focus_handle(),
            tab: Tab::Notes,
            filter: None,
            data: PageData::default(),
            selected_path: None,
            body: cx.new(|cx| Markdown::new(SharedString::default(), None, None, cx)),
            editor: None,
            error: None,
            loaded: false,
            workspace_folder,
            setup_folder: store
                .read(cx)
                .folder()
                .map_or_else(|| paths::home_dir().join("Second Brain"), Into::into),
            moving: Moving::default(),
            reload_task: Task::ready(()),
            _subscriptions: vec![
                cx.subscribe(&search, |this, _, event, cx| {
                    if matches!(event, EditorEvent::BufferEdited) {
                        this.selected_path = None;
                        this.reload(cx);
                    }
                }),
                cx.subscribe(&store, |this, _, event, cx| match event {
                    StoreEvent::FolderChanged => {
                        this.filter = None;
                        this.selected_path = None;
                        this.editor = None;
                        this.store.update(cx, |store, _| store.draft = None);
                        this.reload(cx);
                    }
                    StoreEvent::NotesChanged | StoreEvent::AgentWrote(_) => {
                        this.reload(cx);
                    }
                    StoreEvent::SyncStatusChanged => {
                        cx.notify();
                    }
                    StoreEvent::OtherPcChanged => this.other_pc_changed(cx),
                    StoreEvent::AgentWriteResolved(_) => {}
                }),
            ],
            store,
            search,
        };
        if let Some(note) = this.store.update(cx, |store, _| store.note_to_show.take()) {
            this.show_saved_note(note);
        }
        if let Some(draft) = draft {
            this.start_editing(draft, window, cx);
        }
        this.reload(cx);
        this.other_pc_changed(cx);
        this
    }

    pub(crate) fn reload(&mut self, cx: &mut Context<Self>) {
        if self.store.read(cx).folder().is_none() {
            self.loaded = false;
            cx.notify();
            return;
        }
        let request = LoadRequest {
            workspace_folder: self.workspace_folder.clone(),
            filter: self.filter.clone(),
            query: self.search.read(cx).text(cx).trim().to_string(),
            selected_path: self.selected_path.clone(),
        };
        let work = self.store.update(cx, |store, cx| {
            store.run(cx, move |opened| load(opened, request))
        });
        self.reload_task = cx.spawn(async move |this, cx| {
            let result = work.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok((filter, data)) => {
                        this.filter = Some(filter);
                        let document = data.document.as_ref();
                        this.selected_path = document.map(|document| document.path.clone());
                        let content =
                            document.map_or("", |document| without_repeated_title(document));
                        let content = SharedString::from(content.to_string());
                        this.body.update(cx, |body, cx| body.reset(content, cx));
                        this.data = data;
                        this.error = None;
                    }
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                this.loaded = true;
                cx.notify();
            })
            .ok();
        });
        cx.notify();
    }

    pub(crate) fn project_name(&self, slug: Option<&str>) -> SharedString {
        let Some(slug) = slug else {
            return "Shared".into();
        };
        self.data
            .projects
            .iter()
            .find(|project| project.slug == slug)
            .map_or_else(|| slug.to_string(), |project| project.name.clone())
            .into()
    }

    /// The places a new note can go, with the project of the open folder first.
    pub(crate) fn targets(&self) -> Vec<(SharedString, NoteTarget)> {
        let workspace_project = self.data.workspace_project.as_ref();
        let mut targets = Vec::new();
        if let Some(project) = workspace_project.filter(|project| !project.exists) {
            targets.push((
                project.name.clone().into(),
                NoteTarget::NewProject(project.clone()),
            ));
        }
        let mut projects = self.data.projects.iter().collect::<Vec<_>>();
        projects.sort_by_key(|project| {
            workspace_project.is_none_or(|current| current.slug != project.slug)
        });
        targets.extend(projects.into_iter().map(|project| {
            (
                project.name.clone().into(),
                NoteTarget::Project(project.slug.clone()),
            )
        }));
        targets.push(("Shared by all projects".into(), NoteTarget::Shared));
        targets
    }

    pub(crate) fn default_target(&self) -> NoteTarget {
        match &self.filter {
            Some(Filter::Project(slug)) => NoteTarget::Project(slug.clone()),
            Some(Filter::Shared) => NoteTarget::Shared,
            Some(Filter::All) | None => self
                .targets()
                .into_iter()
                .next()
                .map_or(NoteTarget::Shared, |(_, target)| target),
        }
    }

    pub(crate) fn select_note(&mut self, path: String, cx: &mut Context<Self>) {
        if self.keeps_unsaved_text(cx) {
            return;
        }
        self.editor = None;
        self.tab = Tab::Notes;
        self.store.update(cx, |store, _| store.forget_choice());
        self.selected_path = Some(path);
        self.reload(cx);
    }

    pub(crate) fn show_saved_note(&mut self, path: String) {
        let project = path
            .strip_prefix("projects/")
            .and_then(|rest| rest.split_once('/'))
            .map(|(slug, _)| slug.to_string());
        let is_listed = match (&self.filter, &project) {
            (Some(Filter::All) | None, _) => true,
            (Some(Filter::Shared), project) => project.is_none(),
            (Some(Filter::Project(slug)), project) => {
                project.as_ref().is_none_or(|project| project == slug)
            }
        };
        if !is_listed {
            self.filter = Some(project.map_or(Filter::Shared, Filter::Project));
        }
        self.selected_path = Some(path);
    }

    pub(crate) fn edit_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(document) = self.data.document.clone() else {
            return;
        };
        self.start_editing(
            Draft {
                target: match &document.project {
                    Some(slug) => NoteTarget::Project(slug.clone()),
                    None => NoteTarget::Shared,
                },
                title: document.title.clone(),
                body: document.content.clone(),
                original: Some(document),
            },
            window,
            cx,
        );
    }

    /// Runs a change of the store, and shows on the page when it fails.
    pub(crate) fn run_change(&mut self, change: Task<Result<()>>, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            let result = change.await;
            this.update(cx, |this, cx| {
                if let Err(error) = result {
                    this.error = Some(format!("{error:#}").into());
                    cx.notify();
                }
            })
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn choose_folder(&mut self, use_directly: bool, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some("Choose folder".into()),
        });
        cx.spawn(async move |this, cx| {
            let Some(folder) = paths.await??.and_then(|paths| paths.into_iter().next()) else {
                return anyhow::Ok(());
            };
            this.update(cx, |this, cx| {
                this.setup_folder = folder;
                this.error = None;
                if use_directly {
                    this.use_setup_folder(cx);
                }
                this.other_pc_changed(cx);
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    pub(crate) fn use_setup_folder(&mut self, cx: &mut Context<Self>) {
        let folder = self.setup_folder.clone();
        let change = self
            .store
            .update(cx, |store, cx| store.set_folder(folder, cx));
        self.run_change(change, cx);
    }

    pub(crate) fn sync_now(&mut self, cx: &mut Context<Self>) {
        let sync = self.store.update(cx, |store, cx| store.sync_now(cx));
        cx.spawn(async move |this, cx| {
            let result = sync.await;
            this.update(cx, |this, cx| {
                match result {
                    Ok(_) => this.error = None,
                    Err(error) => this.error = Some(format!("{error:#}").into()),
                }
                cx.notify();
            })
        })
        .detach_and_log_err(cx);
    }

    fn render_setup(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors();
        v_flex()
            .size_full()
            .items_center()
            .justify_center()
            .p_6()
            .child(
                v_flex()
                    .w_full()
                    .max_w(rems(32.))
                    .gap_4()
                    .child(Headline::new("Your Second Brain").size(HeadlineSize::Large))
                    .child(Label::new(
                        "One place for the notes of all your projects. You and your agents can \
                         find things in it. The notes are normal Markdown files in a folder on \
                         this PC.",
                    ))
                    .child(
                        h_flex()
                            .gap_2()
                            .p_2()
                            .border_1()
                            .border_color(colors.border)
                            .rounded_md()
                            .child(
                                Icon::new(IconName::Folder)
                                    .size(IconSize::Small)
                                    .color(Color::Muted),
                            )
                            .child(
                                div().flex_1().min_w_0().child(
                                    Label::new(
                                        self.setup_folder.compact().to_string_lossy().into_owned(),
                                    )
                                    .truncate_start(),
                                ),
                            )
                            .child(Button::new("choose-folder", "Choose…").on_click(
                                cx.listener(|this, _, _, cx| this.choose_folder(false, cx)),
                            )),
                    )
                    .children(self.render_error())
                    .child(
                        h_flex().child(
                            Button::new("use-folder", "Use this folder")
                                .style(ButtonStyle::Tinted(TintColor::Accent))
                                .size(ButtonSize::Large)
                                .on_click(cx.listener(|this, _, _, cx| this.use_setup_folder(cx))),
                        ),
                    )
                    .child(
                        Label::new(if other_pc(cx).is_some() {
                            "The folder is made if it does not exist yet. Your other PC gets a \
                             copy of the notes."
                        } else {
                            "The folder is made if it does not exist yet. If it is a Git \
                             repository, notes sync automatically."
                        })
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                    ),
            )
    }

    pub(crate) fn render_error(&self) -> Option<impl IntoElement + use<>> {
        let error = self.error.clone()?;
        Some(
            Callout::new()
                .severity(Severity::Error)
                .icon(IconName::Warning)
                .title("That did not work")
                .description(error),
        )
    }

    fn render_header(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let waiting_count = self
            .data
            .agent_writes
            .iter()
            .filter(|write| write.status == AgentWriteStatus::Waiting)
            .count();
        let agent_label = match waiting_count {
            0 => "Added by agents".to_string(),
            count => format!("Added by agents ({count})"),
        };
        let folder = self
            .store
            .read(cx)
            .folder()
            .map(|folder| folder.compact().to_string_lossy().into_owned())
            .unwrap_or_default();
        let tab_button = |id: &'static str, label: String, tab: Tab, cx: &mut Context<Self>| {
            Button::new(id, label)
                .size(ButtonSize::Medium)
                .toggle_state(self.tab == tab)
                .selected_style(ButtonStyle::Tinted(TintColor::Accent))
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.tab = tab;
                    this.reload(cx);
                }))
        };

        h_flex()
            .px_4()
            .py_3()
            .gap_4()
            .border_b_1()
            .border_color(cx.theme().colors().border)
            .child(Headline::new("Second Brain").size(HeadlineSize::Medium))
            .child(
                h_flex()
                    .gap_1()
                    .child(tab_button("tab-notes", "Notes".to_string(), Tab::Notes, cx))
                    .child(tab_button("tab-agents", agent_label, Tab::AgentWrites, cx)),
            )
            .child(div().flex_1())
            .child(self.render_sync_controls(cx))
            .child(
                IconButton::new("change-folder", IconName::Folder)
                    .icon_size(IconSize::Small)
                    .icon_color(Color::Muted)
                    .tooltip(Tooltip::text(format!(
                        "Notes folder: {folder}. Click to change."
                    )))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if !this.keeps_unsaved_text(cx) {
                            this.choose_folder(true, cx);
                        }
                    })),
            )
    }

    fn render_sync_controls(&self, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        if let Some(status) = self.render_pc_status(cx) {
            return status;
        }
        let Some(status) = self.store.read(cx).sync_status().cloned() else {
            return h_flex()
                .child(
                    Label::new("On this PC only")
                        .size(LabelSize::Small)
                        .color(Color::Muted),
                )
                .into_any_element();
        };
        let (dot_color, label, tooltip) = sync_status_display(&status);
        let syncing = matches!(status.state, SyncState::Syncing);
        h_flex()
            .gap_2()
            .child(
                h_flex()
                    .id("second-brain-sync-status")
                    .gap_1p5()
                    .tooltip(Tooltip::text(tooltip))
                    .child(Indicator::dot().color(dot_color))
                    .child(Label::new(label).size(LabelSize::Small).color(Color::Muted)),
            )
            .child(
                Button::new("sync-now", "Sync now")
                    .style(ButtonStyle::Outlined)
                    .size(ButtonSize::Compact)
                    .start_icon(
                        Icon::new(IconName::RotateCw)
                            .size(IconSize::Small)
                            .color(Color::Muted),
                    )
                    .disabled(syncing)
                    .on_click(cx.listener(|this, _, _, cx| this.sync_now(cx))),
            )
            .into_any_element()
    }
}

fn sync_status_display(status: &SyncStatus) -> (Color, String, String) {
    let last_synced = status.last_synced_at.as_deref().and_then(relative_time);
    match &status.state {
        SyncState::UpToDate => {
            let label = match &last_synced {
                Some(time) => format!("Synced · {time}"),
                None => "Synced".to_string(),
            };
            let tooltip = match &status.last_synced_at {
                Some(timestamp) => format!("Notes are up to date (last sync: {timestamp})."),
                None => "Notes are up to date.".to_string(),
            };
            (Color::Success, label, tooltip)
        }
        SyncState::Syncing => (
            Color::Accent,
            "Syncing…".to_string(),
            "Synchronizing notes with Git…".to_string(),
        ),
        SyncState::Offline { pending_changes } => {
            let label = match pending_changes {
                0 => "Offline".to_string(),
                1 => "Offline (1 pending)".to_string(),
                count => format!("Offline ({count} pending)"),
            };
            let tooltip = status
                .last_error
                .clone()
                .unwrap_or_else(|| "Git remote could not be reached.".to_string());
            (Color::Warning, label, tooltip)
        }
        SyncState::Conflict { conflict_files } => {
            let count = conflict_files.len();
            let label = if count == 1 {
                "1 conflict".to_string()
            } else {
                format!("{count} conflicts")
            };
            let tooltip = format!("Both versions were kept for: {}", conflict_files.join(", "));
            (Color::Warning, label, tooltip)
        }
        SyncState::BlockedSecret { blocked_notes } => {
            let count = blocked_notes.len();
            let label = if count == 1 {
                "1 note blocked (secret)".to_string()
            } else {
                format!("{count} notes blocked (secret)")
            };
            let paths = blocked_notes
                .iter()
                .map(|note| note.path.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let tooltip = format!("Not pushed because of a suspected secret: {paths}");
            (Color::Error, label, tooltip)
        }
    }
}

/// The title is shown above the note already.
fn without_repeated_title(document: &NoteDocument) -> &str {
    let content = document.content.trim_start();
    let first_line = content.lines().next().unwrap_or_default();
    match first_line.strip_prefix("# ") {
        Some(heading) if heading.trim() == document.title => &content[first_line.len()..],
        _ => content,
    }
}

impl Focusable for SecondBrainPage {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for SecondBrainPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = v_flex()
            .key_context("SecondBrainPage")
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(cx.theme().colors().editor_background);
        if let Some(other) = self.has_to_move(cx) {
            return root.child(self.render_moving(other, cx));
        }
        if self.store.read(cx).folder().is_none() {
            return root.child(self.render_setup(cx));
        }
        if !self.loaded {
            return root;
        }
        let content = match self.tab {
            Tab::Notes => self.render_notes(window, cx).into_any_element(),
            Tab::AgentWrites => self.render_agent_writes(cx).into_any_element(),
        };
        root.child(self.render_header(cx))
            .children(
                self.error
                    .is_some()
                    .then(|| div().px_4().pt_3().children(self.render_error())),
            )
            .children(
                self.render_pc_banner(cx)
                    .map(|banner| div().px_4().pt_3().child(banner)),
            )
            .child(div().flex_1().min_h_0().child(content))
    }
}
