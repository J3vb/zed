mod header;

use std::path::PathBuf;

use anyhow::Result;
use editor::{Editor, EditorEvent};
use gpui::{
    App, Context, Entity, FocusHandle, Focusable, PathPromptOptions, Render, Subscription, Task,
    Window, prelude::*,
};
use markdown::Markdown;
use second_brain::{
    AgentWrite, ListNotesQuery, NoteDocument, NoteSummary, ProjectInfo, ProjectScope, SearchHit,
    SearchNotesQuery, WorkspaceProject,
};
use ui::prelude::*;
use workspace::Workspace;

use crate::{
    note_editor::{Draft, NoteEditor, NoteTarget},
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
    setup_folder: PathBuf,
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
    Ok((
        filter,
        PageData {
            projects,
            workspace_project,
            notes,
            hits,
            document,
            agent_writes: opened.agent_writes.list()?,
        },
    ))
}

impl SecondBrainPage {
    pub fn open(workspace: &mut Workspace, window: &mut Window, cx: &mut Context<Workspace>) {
        if workspace.page::<Self>().is_some() {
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
            setup_folder: paths::home_dir().join("Second Brain"),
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
                    StoreEvent::AgentWriteResolved(_) => {}
                }),
            ],
            store,
            search,
        };
        if let Some(draft) = draft {
            this.start_editing(draft, window, cx);
        }
        this.reload(cx);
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

    fn choose_folder(&mut self, use_directly: bool, cx: &mut Context<Self>) {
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
            .child(div().flex_1().min_h_0().child(content))
    }
}
