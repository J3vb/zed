pub mod agent_writes;
pub mod index;
pub mod mcp;
pub mod note_sync;
pub mod project;
pub mod secrets;
pub mod storage;
pub mod sync;
pub mod workspace_project;

use parking_lot::RwLock;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use thiserror::Error;

pub use agent_writes::{
    AgentChange, AgentWrite, AgentWriteCallback, AgentWriteStatus, AgentWrites, ChangeRequest,
    FactOutcome, FactRequest, FactTarget, PERSON, agent_writes_path,
};
pub use index::{
    ChangeCallback, IndexStats, ListNotesQuery, NoteIndex, NoteSummary, NoteWatcher, SearchHit,
    SearchNotesQuery, WatchChange, default_index_path,
};
pub use mcp::{
    AuthToken, JsonRpcHandler, McpHandler, McpHttpServer, McpServerConfig, default_token_path,
};
pub use project::{
    DetectedGitRemote, ProjectConfigEntry, ProjectInfo, ProjectResolution, ProjectScope,
    ProjectsRegistryFile, ResolutionSource, detect_git_remotes, load_projects_registry,
    normalize_git_remote, validate_project_slug,
};
pub use secrets::{ALLOW_NONSECRET_MARKER, ScanOptions, SecretFinding, scan_filename, scan_text};
pub use storage::{
    AppendNoteRequest, AppendNoteResult, ConflictNote, CreateNoteRequest, CreateNoteResult,
    MoveNoteRequest, MoveNoteResult, NoteDocument, NoteFrontmatter, ValidatedNotePath,
    WriteNoteRequest, WriteNoteResult, slugify_title, today_journal_relative_path,
    validate_note_path,
};
pub use sync::{
    BlockedNote, GitSyncConfig, GitSyncCoordinator, SHARED_SETTINGS_DIR, SyncState, SyncStatus,
    SyncStatusCallback,
};
pub use workspace_project::{WorkspaceProject, project_slug_from_name, slugify};

use project::resolve_project_for_workspace;
use storage::{
    PathLockManager, append_note_to_disk, create_note_on_disk, ensure_notes_layout,
    list_conflict_notes, move_note_on_disk, read_note_from_disk, write_note_to_disk,
};

#[derive(Debug, Error)]
pub enum SecondBrainError {
    #[error("Path is outside the notes directory: {0}")]
    PathOutsideNotesDir(String),

    #[error("Invalid note path: {0}")]
    InvalidPath(String),

    #[error(
        "`{0}` cannot be used as a project name. Use at most 64 lowercase letters, digits, `-` \
         and `_`, starting with a letter or digit. `shared` is reserved for notes about all \
         projects."
    )]
    InvalidProjectSlug(String),

    #[error("Invalid scope: {0}")]
    InvalidScope(String),

    #[error("Note not found: {0}")]
    NoteNotFound(String),

    #[error(
        "Cross-project write denied for target '{target_project}'; specify explicit project parameter"
    )]
    CrossProjectWriteDenied {
        target_project: String,
        requested_project: Option<String>,
    },

    #[error("No active project could be resolved; specify `project` or write under `shared/`")]
    ProjectRequiredForWrite,

    #[error("Write blocked by secret scanner ({} finding(s)): {}", findings.len(), format_findings(findings))]
    SecretDetected { findings: Vec<SecretFinding> },

    #[error("Failed to parse frontmatter: {0}")]
    FrontmatterParse(String),

    #[error("Failed to parse project registry at {path}: {message}")]
    RegistryParse { path: PathBuf, message: String },

    #[error("Note file is not valid UTF-8")]
    InvalidUtf8,

    #[error("Invalid configuration: {0}")]
    InvalidConfig(String),

    #[error("Invalid arguments: {0}")]
    InvalidArguments(String),

    #[error("Search index error: {0}")]
    Index(String),

    #[error("File watcher error: {0}")]
    Watch(String),

    #[error("MCP server error: {0}")]
    McpServer(String),

    #[error("Git sync error: {0}")]
    Sync(String),

    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

fn format_findings(findings: &[SecretFinding]) -> String {
    findings
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

#[derive(Debug, Clone)]
pub struct SecondBrainConfig {
    /// Root directory containing `notes/` and optional `_meta/projects.yaml`.
    pub root_dir: PathBuf,
    /// Machine-local SQLite FTS5 index path. Defaults to an OS cache directory
    /// outside `root_dir` so the index is never committed to Git.
    pub index_path: Option<PathBuf>,
    /// Optional machine-local workspace path -> project slug overrides.
    pub local_project_overrides: BTreeMap<PathBuf, String>,
}

impl SecondBrainConfig {
    pub fn new(root_dir: PathBuf) -> Self {
        Self {
            root_dir,
            index_path: None,
            local_project_overrides: BTreeMap::new(),
        }
    }

    pub fn with_index_path(mut self, index_path: PathBuf) -> Self {
        self.index_path = Some(index_path);
        self
    }

    pub fn with_local_override(mut self, workspace_path: PathBuf, project_slug: String) -> Self {
        self.local_project_overrides
            .insert(workspace_path, project_slug);
        self
    }
}

/// Core handle for the local second brain. Safe to share across the UI panel
/// and the loopback MCP server via `Arc<SecondBrain>`.
pub struct SecondBrain {
    root_dir: PathBuf,
    notes_dir: PathBuf,
    index: Arc<NoteIndex>,
    lock_manager: PathLockManager,
    local_project_overrides: RwLock<BTreeMap<PathBuf, String>>,
    active_workspace: RwLock<Option<PathBuf>>,
    sync_notifier: RwLock<Option<Arc<dyn Fn() + Send + Sync>>>,
    /// "laptop" or "desktop", once the notes are on both.
    this_pc: RwLock<Option<String>>,
}

impl SecondBrain {
    pub fn open(config: SecondBrainConfig) -> Result<Self, SecondBrainError> {
        let notes_dir = ensure_notes_layout(&config.root_dir)?;
        let index_path = config
            .index_path
            .unwrap_or_else(|| default_index_path(&config.root_dir));

        let lock_dir = index_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .join("locks");
        let lock_manager = PathLockManager::new(lock_dir)?;
        let index = Arc::new(NoteIndex::open_or_rebuild(index_path, &notes_dir)?);

        Ok(Self {
            root_dir: config.root_dir,
            notes_dir,
            index,
            lock_manager,
            local_project_overrides: RwLock::new(config.local_project_overrides),
            active_workspace: RwLock::new(None),
            sync_notifier: RwLock::new(None),
            this_pc: RwLock::new(None),
        })
    }

    pub(crate) fn set_sync_notifier(&self, notifier: Option<Arc<dyn Fn() + Send + Sync>>) {
        *self.sync_notifier.write() = notifier;
    }

    pub fn set_this_pc(&self, this_pc: Option<String>) {
        *self.this_pc.write() = this_pc;
    }

    /// Changes the file of a note as a whole, or removes it. Returns `false` when
    /// the file is no longer what `expected` says, and then leaves it alone.
    pub(crate) fn replace_file(
        &self,
        relative_path: &str,
        expected: Option<&str>,
        text: Option<&str>,
    ) -> Result<bool, SecondBrainError> {
        let validated = validate_note_path(&self.notes_dir, relative_path)?;
        {
            let _lock = self.lock_manager.acquire(&validated.relative_path)?;
            if !storage::replace_if_unchanged(&validated.absolute_path, expected, text)? {
                return Ok(false);
            }
        }
        // The file is what counts. The index catches up on the next scan.
        if let Err(error) = self
            .index
            .upsert_note_from_disk(&self.notes_dir, &validated.relative_path)
        {
            log::warn!("Failed to index {}: {error}", validated.relative_path);
        }
        Ok(true)
    }

    pub(crate) fn replace_outside_notes(
        &self,
        absolute_path: &Path,
        expected: Option<&str>,
        text: Option<&str>,
    ) -> Result<bool, SecondBrainError> {
        let _lock = self
            .lock_manager
            .acquire(&absolute_path.to_string_lossy())?;
        storage::replace_if_unchanged(absolute_path, expected, text)
    }

    fn notify_sync_change(&self) {
        if let Some(notifier) = self.sync_notifier.read().as_ref() {
            notifier();
        }
    }

    pub fn root_dir(&self) -> &Path {
        &self.root_dir
    }

    pub fn notes_dir(&self) -> &Path {
        &self.notes_dir
    }

    pub fn index_path(&self) -> &Path {
        self.index.index_path()
    }

    pub fn set_active_workspace(&self, workspace_dir: Option<PathBuf>) {
        *self.active_workspace.write() = workspace_dir;
    }

    pub fn active_workspace(&self) -> Option<PathBuf> {
        self.active_workspace.read().clone()
    }

    pub fn set_local_project_override(
        &self,
        workspace_dir: PathBuf,
        project_slug: String,
    ) -> Result<(), SecondBrainError> {
        validate_project_slug(&project_slug)?;
        self.local_project_overrides
            .write()
            .insert(workspace_dir, project_slug);
        Ok(())
    }

    pub fn resolve_project(
        &self,
        workspace_dir: &Path,
    ) -> Result<ProjectResolution, SecondBrainError> {
        let overrides = self.local_project_overrides.read();
        resolve_project_for_workspace(&self.root_dir, workspace_dir, &overrides)
    }

    pub fn list_projects(&self) -> Result<Vec<ProjectInfo>, SecondBrainError> {
        let registry = load_projects_registry(&self.root_dir)?;
        let counts = self.index.project_note_counts()?;

        let mut slugs: BTreeSet<String> = registry.projects.keys().cloned().collect();
        let projects_root = self.notes_dir.join("projects");
        if projects_root.is_dir() {
            let entries = fs::read_dir(&projects_root).map_err(|error| SecondBrainError::Io {
                path: projects_root.clone(),
                source: error,
            })?;
            for entry in entries.flatten() {
                if entry.file_type().is_ok_and(|file_type| file_type.is_dir())
                    && let Some(name) = entry.file_name().to_str()
                    && validate_project_slug(name).is_ok()
                {
                    slugs.insert(name.to_string());
                }
            }
        }

        let mut result = Vec::with_capacity(slugs.len());
        for slug in slugs {
            let entry = registry.projects.get(&slug);
            let name = entry
                .and_then(|item| item.name.clone())
                .unwrap_or_else(|| slug.clone());
            let remotes = entry.map(|item| item.remotes.clone()).unwrap_or_default();
            let aliases = entry.map(|item| item.aliases.clone()).unwrap_or_default();
            let summary = read_project_summary(&self.notes_dir, &slug);
            let note_count = counts.get(&slug).copied().unwrap_or(0);

            result.push(ProjectInfo {
                slug,
                name,
                summary,
                remotes,
                aliases,
                note_count,
            });
        }

        Ok(result)
    }

    pub fn ensure_project(
        &self,
        slug: &str,
        name: Option<&str>,
    ) -> Result<ProjectInfo, SecondBrainError> {
        validate_project_slug(slug)?;
        let project_dir = self.notes_dir.join("projects").join(slug);
        for subfolder in ["memory", "notes", "journal"] {
            let path = project_dir.join(subfolder);
            fs::create_dir_all(&path).map_err(|error| SecondBrainError::Io {
                path,
                source: error,
            })?;
        }

        let project_note_rel = format!("projects/{slug}/project.md");
        let project_note_abs = project_dir.join("project.md");
        if !project_note_abs.exists() {
            let title = name
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .unwrap_or(slug);
            self.write_note(WriteNoteRequest {
                path: project_note_rel,
                title: title.to_string(),
                tags: vec!["project".to_string()],
                content: format!("# {title}\n\nProject overview and key decisions.\n"),
                project: Some(slug.to_string()),
                expected_revision: None,
                updated_by: Some("second-brain".to_string()),
                active_project: Some(slug.to_string()),
            })?;
        }

        self.list_projects()?
            .into_iter()
            .find(|project| project.slug == slug)
            .ok_or_else(|| SecondBrainError::InvalidProjectSlug(slug.to_string()))
    }

    pub fn read_note(
        &self,
        relative_path: &str,
        max_chars: Option<usize>,
    ) -> Result<NoteDocument, SecondBrainError> {
        read_note_from_disk(&self.notes_dir, relative_path, max_chars)
    }

    pub fn write_note(
        &self,
        request: WriteNoteRequest,
    ) -> Result<WriteNoteResult, SecondBrainError> {
        let result = write_note_to_disk(
            &self.notes_dir,
            &self.lock_manager,
            &request,
            self.this_pc.read().as_deref(),
        )?;
        if let WriteNoteResult::Written {
            ref path,
            ref conflict_backup_path,
            ..
        } = result
        {
            self.index.upsert_note_from_disk(&self.notes_dir, path)?;
            if let Some(backup_path) = conflict_backup_path {
                self.index
                    .upsert_note_from_disk(&self.notes_dir, backup_path)?;
            }
            self.notify_sync_change();
        }
        Ok(result)
    }

    pub fn append_note(
        &self,
        request: AppendNoteRequest,
    ) -> Result<AppendNoteResult, SecondBrainError> {
        let result = append_note_to_disk(
            &self.notes_dir,
            &self.lock_manager,
            &request,
            self.this_pc.read().as_deref(),
        )?;
        self.index
            .upsert_note_from_disk(&self.notes_dir, &result.path)?;
        self.notify_sync_change();
        Ok(result)
    }

    pub fn create_note(
        &self,
        request: CreateNoteRequest,
    ) -> Result<CreateNoteResult, SecondBrainError> {
        let result = create_note_on_disk(
            &self.notes_dir,
            &self.lock_manager,
            &request,
            self.this_pc.read().as_deref(),
        )?;
        self.index
            .upsert_note_from_disk(&self.notes_dir, &result.path)?;
        self.notify_sync_change();
        Ok(result)
    }

    pub fn move_note(&self, request: MoveNoteRequest) -> Result<MoveNoteResult, SecondBrainError> {
        let result = move_note_on_disk(
            &self.notes_dir,
            &self.lock_manager,
            &request,
            self.this_pc.read().as_deref(),
        )?;
        self.index
            .upsert_note_from_disk(&self.notes_dir, &result.destination_path)?;
        if result.source_path != result.destination_path {
            self.index.remove_note(&result.source_path)?;
        }
        self.notify_sync_change();
        Ok(result)
    }

    pub fn search_notes(
        &self,
        query: SearchNotesQuery,
    ) -> Result<Vec<SearchHit>, SecondBrainError> {
        self.index.search(&query)
    }

    pub fn list_notes(&self, query: ListNotesQuery) -> Result<Vec<NoteSummary>, SecondBrainError> {
        self.index.list_notes(&query)
    }

    pub fn resolve_absolute_path(&self, relative_path: &str) -> Result<PathBuf, SecondBrainError> {
        let validated = validate_note_path(&self.notes_dir, relative_path)?;
        Ok(validated.absolute_path)
    }

    pub fn list_conflicts(&self) -> Result<Vec<ConflictNote>, SecondBrainError> {
        list_conflict_notes(&self.notes_dir)
    }

    pub fn today_journal_path(&self, project: Option<&str>) -> Result<String, SecondBrainError> {
        today_journal_relative_path(project)
    }

    pub fn rebuild_index(&self) -> Result<IndexStats, SecondBrainError> {
        self.index.rebuild_from_disk(&self.notes_dir)
    }

    pub fn sync_index(&self) -> Result<IndexStats, SecondBrainError> {
        self.index.sync_incremental(&self.notes_dir)
    }

    pub fn index_stats(&self) -> Result<IndexStats, SecondBrainError> {
        self.index.stats()
    }

    pub fn start_watcher(
        &self,
        on_change: Option<ChangeCallback>,
    ) -> Result<NoteWatcher, SecondBrainError> {
        NoteWatcher::start(self.notes_dir.clone(), self.index.clone(), on_change)
    }
}

pub fn start_mcp_server(
    brain: Arc<SecondBrain>,
    config: McpServerConfig,
) -> Result<McpHttpServer, SecondBrainError> {
    McpHttpServer::start(brain, config)
}

pub fn start_git_sync(
    brain: Arc<SecondBrain>,
    config: GitSyncConfig,
    on_status: Option<SyncStatusCallback>,
) -> Result<GitSyncCoordinator, SecondBrainError> {
    GitSyncCoordinator::start(brain, config, on_status)
}

fn read_project_summary(notes_dir: &Path, slug: &str) -> Option<String> {
    let relative_path = format!("projects/{slug}/project.md");
    let document = read_note_from_disk(notes_dir, &relative_path, Some(1000)).ok()?;
    let summary_lines: Vec<&str> = document
        .content
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .take(3)
        .collect();
    if summary_lines.is_empty() {
        None
    } else {
        Some(summary_lines.join(" "))
    }
}
