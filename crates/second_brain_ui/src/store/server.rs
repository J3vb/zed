use super::{SecondBrainStore, StoreEvent};
use anyhow::{Result, anyhow, ensure};
use gpui::{Context, Task, prelude::*};
use second_brain::{
    CreateNoteRequest, CreateNoteResult, NoteDocument, ProjectScope, ScanOptions, SearchHit,
    SearchNotesQuery, SecondBrain, scan_text, validate_note_path, validate_project_slug,
};
use std::sync::Arc;

impl SecondBrainStore {
    pub fn server_mode(&self) -> bool {
        self.sync_gate.is_paused()
    }

    pub fn set_server_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        self.sync_gate.set_paused(enabled);
        if !enabled {
            self.stop_sharing();
        }
        cx.emit(StoreEvent::SyncStatusChanged);
        cx.notify();
    }

    pub fn sharing_notes(&self) -> bool {
        self.server_access.is_some()
    }

    pub fn stop_sharing(&mut self) {
        self.server_access = None;
    }

    pub fn start_sharing(&mut self, cx: &mut Context<Self>) -> Task<Result<()>> {
        self.stop_sharing();
        let generation = self.generation;
        let gate = self.sync_gate.clone();
        cx.spawn(async move |this, cx| {
            cx.background_spawn(async move { gate.wait_for_idle() })
                .await;
            this.update(cx, |this, _| {
                ensure!(this.server_mode(), "Server mode was cancelled");
                ensure!(
                    this.generation == generation,
                    "The notebook changed. Review it and restart sharing."
                );
                ensure!(
                    this.folder.is_some(),
                    "Choose a Second Brain folder or turn off note sharing."
                );
                this.server_access = Some(Arc::new(()));
                Ok(())
            })?
        })
    }

    fn server_request<T: Send + 'static>(
        &mut self,
        cx: &mut Context<Self>,
        work: impl FnOnce(&SecondBrain) -> Result<T> + Send + 'static,
    ) -> Task<Result<T>> {
        let Some(access) = &self.server_access else {
            return Task::ready(Err(anyhow!("Start server mode on the laptop first")));
        };
        if self.folder.is_none() {
            return Task::ready(Err(anyhow!(
                "Choose a Second Brain folder on the laptop first"
            )));
        }
        let access = Arc::downgrade(access);
        let opened = self.open(cx);
        cx.background_spawn(async move {
            let opened = opened
                .await
                .map_err(|_| anyhow!("Check the Second Brain folder on the laptop"))?;
            ensure!(access.upgrade().is_some(), "Server mode was cancelled");
            work(&opened.brain)
        })
    }

    /// The host supplies the authorized notebook slug. None only grants shared notes.
    pub fn server_read_note(
        &mut self,
        project: Option<String>,
        path: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<NoteDocument>> {
        self.server_request(cx, move |brain| {
            read_server_note(brain, project.as_deref(), &path)
        })
    }

    pub fn server_search_notes(
        &mut self,
        project: Option<String>,
        query: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<Vec<SearchHit>>> {
        self.server_request(cx, move |brain| {
            ensure!(query.len() <= 4096, "Shorten the Second Brain search query");
            let scope = match &project {
                Some(slug) => {
                    validate_project_slug(slug).map_err(|_| anyhow!("Invalid notebook project"))?;
                    ProjectScope::Project(slug.clone())
                }
                None => ProjectScope::Shared,
            };
            let mut hits = brain
                .search_notes(SearchNotesQuery {
                    query,
                    scope: Some(scope),
                    ..Default::default()
                })
                .map_err(|_| anyhow!("Check the Second Brain search index on the laptop"))?;
            // Index entries may be stale or refer to files changed outside Zed.
            hits.retain_mut(|hit| {
                let Ok(note) = read_server_note(brain, project.as_deref(), &hit.path) else {
                    return false;
                };
                hit.title = note.title;
                hit.tags = note.tags;
                hit.updated = note.updated;
                hit.snippet = note.content.chars().take(240).collect();
                true
            });
            Ok(hits)
        })
    }

    /// Only for a user creating a new note. Agent edits still go through AgentWrites.
    pub fn server_create_note(
        &mut self,
        project: Option<String>,
        title: String,
        content: String,
        cx: &mut Context<Self>,
    ) -> Task<Result<CreateNoteResult>> {
        let work = self.server_request(cx, move |brain| {
            ensure!(
                !title.trim().is_empty() && title.len() <= 512 && content.len() <= 1024 * 1024,
                "Provide a title up to 512 bytes and a note up to 1 MiB"
            );
            let directory = match project.as_deref() {
                Some(slug) => {
                    validate_project_slug(slug).map_err(|_| anyhow!("Invalid notebook project"))?;
                    format!("projects/{slug}/notes")
                }
                None => "shared/notes".to_owned(),
            };
            check_server_path(brain, &directory)?;
            brain
                .create_note(CreateNoteRequest {
                    title,
                    project,
                    folder: None,
                    tags: Vec::new(),
                    content,
                    updated_by: Some(second_brain::PERSON.to_owned()),
                })
                .map_err(|error| match error {
                    second_brain::SecondBrainError::SecretDetected { .. } => {
                        anyhow!("Remove possible secrets before saving the note")
                    }
                    _ => anyhow!(
                        "Check the notebook and available storage on the laptop before retrying"
                    ),
                })
        });
        cx.spawn(async move |this, cx| {
            let created = work.await?;
            this.update(cx, |_, cx| cx.emit(StoreEvent::NotesChanged))?;
            Ok(created)
        })
    }
}

fn check_server_path(brain: &SecondBrain, relative_path: &str) -> Result<()> {
    // An in-tree link is safe for a local user but can cross a client's project boundary.
    let mut path = brain.notes_dir().to_owned();
    for component in std::iter::once("").chain(relative_path.split('/')) {
        if !component.is_empty() {
            path.push(component);
        }
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                ensure!(
                    !metadata.is_symlink(),
                    "Linked notes are unavailable in server mode"
                );
                #[cfg(windows)]
                {
                    use std::os::windows::fs::MetadataExt;
                    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
                    ensure!(
                        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
                        "Linked notes are unavailable in server mode"
                    );
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
            Err(_) => return Err(anyhow!("Check access to the notebook on the laptop")),
        }
    }
    Ok(())
}

fn read_server_note(
    brain: &SecondBrain,
    project: Option<&str>,
    path: &str,
) -> Result<NoteDocument> {
    let unavailable = || anyhow!("Note unavailable in this notebook project");
    let validated = validate_note_path(brain.notes_dir(), path).map_err(|_| unavailable())?;
    ensure!(validated.project.as_deref() == project, unavailable());
    check_server_path(brain, &validated.relative_path)?;
    let metadata = std::fs::metadata(&validated.absolute_path).map_err(|_| unavailable())?;
    ensure!(
        metadata.is_file() && metadata.len() <= 2 * 1024 * 1024,
        "Open this large note on the laptop"
    );
    let note = brain
        .read_note(&validated.relative_path, None)
        .map_err(|_| unavailable())?;
    ensure!(
        note.content.len() <= 1024 * 1024,
        "Open this large note on the laptop"
    );
    let fields = [&note.path, &note.title, &note.content]
        .into_iter()
        .chain(&note.tags)
        .chain(&note.updated)
        .chain(&note.updated_by)
        .chain(&note.conflict_of);
    ensure!(
        fields
            .into_iter()
            .all(|text| scan_text(text, ScanOptions::default()).is_empty()),
        "Review possible secrets in this note on the laptop"
    );
    Ok(note)
}
