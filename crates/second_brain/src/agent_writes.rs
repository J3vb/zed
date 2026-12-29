//! What agents save by themselves: one short fact at a time, listed so that it
//! can be undone. Changes to existing text always wait for approval.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::storage::{atomic_write_file, now_rfc3339, title_fallback_from_path};
use crate::{
    AppendNoteRequest, NoteDocument, ScanOptions, SecondBrain, SecondBrainError, WriteNoteRequest,
    WriteNoteResult, scan_text, validate_note_path,
};

pub const MAX_FACT_CHARS: usize = 500;
pub const MAX_CHANGE_CHARS: usize = 16_000;
/// Author name for what the person does on the page.
pub const PERSON: &str = "you";

const MAX_REASON_CHARS: usize = 300;
const MAX_WAITING_ENTRIES: usize = 100;
const MAX_FINISHED_ENTRIES: usize = 500;
const MAX_LOG_BYTES: u64 = 32 * 1024 * 1024;
const FACTS_NOTE: &str = "memory/facts.md";
const LOG_LOCK: &str = "agent-writes";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentWriteStatus {
    /// Not in the notes yet: the person has to approve it.
    Waiting,
    Saved,
    Undone,
    Declined,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentChange {
    Add { text: String },
    Replace { old_text: String, new_text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RestorePoint {
    content: String,
    revision_after: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentWrite {
    pub id: String,
    pub agent: String,
    pub reason: String,
    pub time: String,
    pub path: String,
    pub project: Option<String>,
    pub change: AgentChange,
    pub status: AgentWriteStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    restore: Option<RestorePoint>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactOutcome {
    Saved(AgentWrite),
    Waiting(AgentWrite),
    AlreadyThere { path: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FactTarget {
    Shared,
    Project(String),
}

#[derive(Debug, Clone)]
pub struct FactRequest {
    pub text: String,
    pub reason: String,
    pub agent: String,
    pub target: FactTarget,
    /// Path inside the target, such as `memory/decisions.md`.
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ChangeRequest {
    /// Path as returned by the search, starting with `shared/` or `projects/`.
    pub path: String,
    pub old_text: String,
    pub new_text: String,
    pub reason: String,
    pub agent: String,
}

pub type AgentWriteCallback = Arc<dyn Fn(&AgentWrite) + Send + Sync>;

pub struct AgentWrites {
    brain: Arc<SecondBrain>,
    log_path: PathBuf,
    ask_first: AtomicBool,
    on_agent_write: Option<AgentWriteCallback>,
}

impl AgentWrites {
    pub fn new(
        brain: Arc<SecondBrain>,
        log_path: PathBuf,
        ask_first: bool,
        on_agent_write: Option<AgentWriteCallback>,
    ) -> Self {
        Self {
            brain,
            log_path,
            ask_first: AtomicBool::new(ask_first),
            on_agent_write,
        }
    }

    pub fn ask_first(&self) -> bool {
        self.ask_first.load(Ordering::Relaxed)
    }

    pub fn set_ask_first(&self, ask_first: bool) {
        self.ask_first.store(ask_first, Ordering::Relaxed);
    }

    /// Newest first.
    pub fn list(&self) -> Result<Vec<AgentWrite>, SecondBrainError> {
        let mut entries = self.load()?;
        for entry in &mut entries {
            entry.restore = None;
        }
        entries.reverse();
        Ok(entries)
    }

    pub fn add_fact(&self, request: FactRequest) -> Result<FactOutcome, SecondBrainError> {
        let text = single_line(&request.text);
        let reason = single_line(&request.reason);
        if text.is_empty() || reason.is_empty() {
            return Err(SecondBrainError::InvalidArguments(
                "`text` and `reason` must not be empty".to_string(),
            ));
        }
        if text.chars().count() > MAX_FACT_CHARS {
            return Err(SecondBrainError::InvalidArguments(format!(
                "Save one short fact at a time, of at most {MAX_FACT_CHARS} characters"
            )));
        }

        let note = request.note.as_deref().unwrap_or(FACTS_NOTE).trim();
        let path = match &request.target {
            FactTarget::Shared => {
                format!("shared/{}", note.strip_prefix("shared/").unwrap_or(note))
            }
            FactTarget::Project(slug) => {
                let prefix = format!("projects/{slug}/");
                format!("{prefix}{}", note.strip_prefix(&prefix).unwrap_or(note))
            }
        };
        let validated = validate_note_path(self.brain.notes_dir(), &path)?;
        let mut entry = AgentWrite {
            id: Uuid::new_v4().to_string(),
            agent: agent_name(&request.agent),
            reason: truncate(&reason, MAX_REASON_CHARS),
            time: now_rfc3339(),
            path: validated.relative_path,
            project: validated.project,
            change: AgentChange::Add { text: text.clone() },
            status: AgentWriteStatus::Waiting,
            restore: None,
        };
        check_for_secrets([&text, &entry.reason, &entry.agent])?;

        let _lock = self.brain.lock_manager.acquire(LOG_LOCK)?;
        let existing_entries = self.load()?;
        let is_same_waiting = |other: &AgentWrite| {
            other.status == AgentWriteStatus::Waiting
                && other.path == entry.path
                && other.change == entry.change
        };
        let already_there = match self.read_existing(&entry.path)? {
            Some(document) => find_fact(&document.content, &text).is_some(),
            None => false,
        };
        if already_there || existing_entries.iter().any(is_same_waiting) {
            return Ok(FactOutcome::AlreadyThere { path: entry.path });
        }

        let outcome = if self.ask_first() {
            let waiting_count = existing_entries
                .iter()
                .filter(|item| item.status == AgentWriteStatus::Waiting)
                .count();
            if waiting_count >= MAX_WAITING_ENTRIES {
                return Err(SecondBrainError::InvalidArguments(format!(
                    "There are already {MAX_WAITING_ENTRIES} agent proposals waiting for approval"
                )));
            }
            FactOutcome::Waiting(entry.clone())
        } else {
            self.apply(&mut entry)?;
            FactOutcome::Saved(entry.clone())
        };
        self.push_loaded(existing_entries, entry.clone())?;
        self.notify(&entry);
        Ok(outcome)
    }

    pub fn propose_change(&self, request: ChangeRequest) -> Result<AgentWrite, SecondBrainError> {
        let document = self.brain.read_note(&request.path, None)?;
        let reason = single_line(&request.reason);
        if request.old_text.trim().is_empty() || reason.is_empty() {
            return Err(SecondBrainError::InvalidArguments(
                "`old_text` and `reason` must not be empty".to_string(),
            ));
        }
        if request.old_text.chars().count() > MAX_CHANGE_CHARS
            || request.new_text.chars().count() > MAX_CHANGE_CHARS
        {
            return Err(SecondBrainError::InvalidArguments(format!(
                "Proposed replacement text must be at most {MAX_CHANGE_CHARS} characters"
            )));
        }
        replace_once(&document.content, &request.old_text, &request.new_text)?;
        check_for_secrets([
            &request.old_text,
            &request.new_text,
            &reason,
            &request.agent,
        ])?;

        let entry = AgentWrite {
            id: Uuid::new_v4().to_string(),
            agent: agent_name(&request.agent),
            reason: truncate(&reason, MAX_REASON_CHARS),
            time: now_rfc3339(),
            path: document.path,
            project: document.project,
            change: AgentChange::Replace {
                old_text: request.old_text,
                new_text: request.new_text,
            },
            status: AgentWriteStatus::Waiting,
            restore: None,
        };
        let _lock = self.brain.lock_manager.acquire(LOG_LOCK)?;
        let existing_entries = self.load()?;
        let waiting_count = existing_entries
            .iter()
            .filter(|item| item.status == AgentWriteStatus::Waiting)
            .count();
        if waiting_count >= MAX_WAITING_ENTRIES {
            return Err(SecondBrainError::InvalidArguments(format!(
                "There are already {MAX_WAITING_ENTRIES} agent proposals waiting for approval"
            )));
        }
        self.push_loaded(existing_entries, entry.clone())?;
        self.notify(&entry);
        Ok(entry)
    }

    /// Puts a waiting or undone write in the notes.
    pub fn approve(&self, id: &str) -> Result<AgentWrite, SecondBrainError> {
        self.update(id, |entry| match entry.status {
            AgentWriteStatus::Saved => Ok(()),
            _ => self.apply(entry),
        })
    }

    pub fn decline(&self, id: &str) -> Result<AgentWrite, SecondBrainError> {
        self.update(id, |entry| {
            if entry.status == AgentWriteStatus::Waiting {
                entry.status = AgentWriteStatus::Declined;
            }
            Ok(())
        })
    }

    pub fn undo(&self, id: &str) -> Result<AgentWrite, SecondBrainError> {
        self.update(id, |entry| {
            if entry.status != AgentWriteStatus::Saved {
                return Ok(());
            }
            let document = self.brain.read_note(&entry.path, None)?;
            match &entry.change {
                AgentChange::Add { text } => {
                    let content = remove_fact(&document.content, text).ok_or_else(changed_since)?;
                    if content.trim().is_empty() {
                        self.remove_empty_note(&document, &content)?;
                    } else {
                        self.save(&document, content, PERSON)?;
                    }
                }
                AgentChange::Replace { .. } => {
                    let restore = entry
                        .restore
                        .take_if(|restore| restore.revision_after == document.revision)
                        .ok_or_else(changed_since)?;
                    self.save(&document, restore.content, PERSON)?;
                }
            }
            entry.status = AgentWriteStatus::Undone;
            Ok(())
        })
    }

    fn apply(&self, entry: &mut AgentWrite) -> Result<(), SecondBrainError> {
        match &entry.change {
            AgentChange::Add { text } => {
                let line = format!("- {text}");
                match self.read_existing(&entry.path)? {
                    Some(document) if find_fact(&document.content, text).is_some() => {}
                    Some(_) => {
                        self.brain.append_note(AppendNoteRequest {
                            path: entry.path.clone(),
                            content: line,
                            heading: None,
                            project: entry.project.clone(),
                            updated_by: Some(entry.agent.clone()),
                            active_project: None,
                        })?;
                    }
                    None => {
                        self.brain.write_note(WriteNoteRequest {
                            path: entry.path.clone(),
                            title: title_from_path(&entry.path),
                            tags: Vec::new(),
                            content: line,
                            project: entry.project.clone(),
                            expected_revision: None,
                            updated_by: Some(entry.agent.clone()),
                            active_project: None,
                        })?;
                    }
                }
            }
            AgentChange::Replace { old_text, new_text } => {
                let document = self.brain.read_note(&entry.path, None)?;
                let content = replace_once(&document.content, old_text, new_text)?;
                let revision_after = self.save(&document, content, &entry.agent)?;
                entry.restore = Some(RestorePoint {
                    content: document.content,
                    revision_after,
                });
            }
        }
        entry.status = AgentWriteStatus::Saved;
        Ok(())
    }

    fn save(
        &self,
        document: &NoteDocument,
        content: String,
        author: &str,
    ) -> Result<String, SecondBrainError> {
        let result = self.brain.write_note(WriteNoteRequest {
            path: document.path.clone(),
            title: document.title.clone(),
            tags: document.tags.clone(),
            content,
            project: document.project.clone(),
            expected_revision: Some(document.revision.clone()),
            updated_by: Some(author.to_string()),
            active_project: None,
        })?;
        match result {
            WriteNoteResult::Written { revision, .. } => Ok(revision),
            WriteNoteResult::RevisionConflict { .. } => Err(changed_since()),
        }
    }

    fn remove_empty_note(
        &self,
        document: &NoteDocument,
        content: &str,
    ) -> Result<(), SecondBrainError> {
        self.save(document, content.to_string(), PERSON)?;
        let _lock = self.brain.lock_manager.acquire(&document.path)?;
        let current = self.brain.read_note(&document.path, None)?;
        if !current.content.trim().is_empty() {
            return Ok(());
        }
        let path = self.brain.resolve_absolute_path(&document.path)?;
        fs::remove_file(&path).map_err(|source| SecondBrainError::Io { path, source })?;
        self.brain.index.remove_note(&document.path)?;
        Ok(())
    }

    fn read_existing(&self, path: &str) -> Result<Option<NoteDocument>, SecondBrainError> {
        match self.brain.read_note(path, None) {
            Ok(document) => Ok(Some(document)),
            Err(SecondBrainError::NoteNotFound(_)) => Ok(None),
            Err(error) => Err(error),
        }
    }

    fn notify(&self, entry: &AgentWrite) {
        if let Some(on_agent_write) = &self.on_agent_write {
            on_agent_write(entry);
        }
    }

    fn update(
        &self,
        id: &str,
        change: impl FnOnce(&mut AgentWrite) -> Result<(), SecondBrainError>,
    ) -> Result<AgentWrite, SecondBrainError> {
        let _lock = self.brain.lock_manager.acquire(LOG_LOCK)?;
        let mut entries = self.load()?;
        let entry = entries
            .iter_mut()
            .find(|entry| entry.id == id)
            .ok_or_else(|| {
                SecondBrainError::InvalidArguments("This addition is not listed anymore".into())
            })?;
        change(entry)?;
        let entry = entry.clone();
        self.store(&mut entries)?;
        Ok(entry)
    }

    fn push_loaded(
        &self,
        mut entries: Vec<AgentWrite>,
        entry: AgentWrite,
    ) -> Result<(), SecondBrainError> {
        entries.push(entry);
        // Count only non-Waiting entries toward MAX_FINISHED_ENTRIES so pending
        // proposals can never evict Saved entries and their undo snapshots.
        let finished_count = entries
            .iter()
            .filter(|item| item.status != AgentWriteStatus::Waiting)
            .count();
        let mut surplus = finished_count.saturating_sub(MAX_FINISHED_ENTRIES);
        entries.retain(|item| {
            let keep = surplus == 0 || item.status == AgentWriteStatus::Waiting;
            if !keep {
                surplus -= 1;
            }
            keep
        });
        self.store(&mut entries)
    }

    // Read from disk every time, because two Zed windows can be separate processes.
    fn load(&self) -> Result<Vec<AgentWrite>, SecondBrainError> {
        use std::io::Read as _;

        let metadata = match fs::symlink_metadata(&self.log_path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Vec::new());
            }
            Err(source) => {
                return Err(SecondBrainError::Io {
                    path: self.log_path.clone(),
                    source,
                });
            }
        };
        if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
            return Err(SecondBrainError::InvalidConfig(format!(
                "Agent writes log must be a regular file: {}",
                self.log_path.display()
            )));
        }
        if metadata.len() > MAX_LOG_BYTES {
            return Err(SecondBrainError::InvalidConfig(
                "Agent writes log exceeds maximum supported size".to_string(),
            ));
        }
        let file = fs::File::open(&self.log_path).map_err(|source| SecondBrainError::Io {
            path: self.log_path.clone(),
            source,
        })?;
        let mut content = Vec::with_capacity(metadata.len() as usize);
        file.take(MAX_LOG_BYTES + 1)
            .read_to_end(&mut content)
            .map_err(|source| SecondBrainError::Io {
                path: self.log_path.clone(),
                source,
            })?;
        if content.len() as u64 > MAX_LOG_BYTES {
            return Err(SecondBrainError::InvalidConfig(
                "Agent writes log exceeds maximum supported size".to_string(),
            ));
        }
        serde_json::from_slice(&content).map_err(|error| SecondBrainError::RegistryParse {
            path: self.log_path.clone(),
            message: error.to_string(),
        })
    }

    fn store(&self, entries: &mut [AgentWrite]) -> Result<(), SecondBrainError> {
        loop {
            let content = serde_json::to_vec_pretty(entries)
                .map_err(|error| SecondBrainError::InvalidArguments(error.to_string()))?;
            if content.len() as u64 <= MAX_LOG_BYTES {
                return atomic_write_file(&self.log_path, &content);
            }
            // Drop the oldest historical restore snapshot (excluding the newest entry)
            // before persisting so the log never grows beyond MAX_LOG_BYTES on disk.
            let last_index = entries.len().saturating_sub(1);
            if let Some(entry_with_restore) = entries[..last_index]
                .iter_mut()
                .find(|item| item.restore.is_some())
            {
                entry_with_restore.restore = None;
                continue;
            }
            return Err(SecondBrainError::InvalidConfig(
                "Agent writes log exceeds maximum supported size".to_string(),
            ));
        }
    }
}

fn changed_since() -> SecondBrainError {
    SecondBrainError::InvalidArguments(
        "The note was changed since then. Open the note to change it yourself.".to_string(),
    )
}

fn check_for_secrets<'a>(
    texts: impl IntoIterator<Item = &'a String>,
) -> Result<(), SecondBrainError> {
    let findings = texts
        .into_iter()
        .flat_map(|text| scan_text(text, ScanOptions::default()))
        .collect::<Vec<_>>();
    if findings.is_empty() {
        Ok(())
    } else {
        Err(SecondBrainError::SecretDetected { findings })
    }
}

fn replace_once(content: &str, old_text: &str, new_text: &str) -> Result<String, SecondBrainError> {
    match content.matches(old_text).count() {
        1 => Ok(content.replacen(old_text, new_text, 1)),
        0 => Err(SecondBrainError::InvalidArguments(
            "The old text is not in the note (anymore)".to_string(),
        )),
        count => Err(SecondBrainError::InvalidArguments(format!(
            "The old text is in the note {count} times; include more of the text around it"
        ))),
    }
}

fn find_fact(content: &str, text: &str) -> Option<usize> {
    let line = format!("- {text}");
    content
        .lines()
        .collect::<Vec<_>>()
        .iter()
        .rposition(|candidate| candidate.trim_end() == line)
}

fn remove_fact(content: &str, text: &str) -> Option<String> {
    let index = find_fact(content, text)?;
    let mut lines = content.lines().collect::<Vec<_>>();
    lines.remove(index);
    if index > 0 && lines[index - 1].trim().is_empty() {
        lines.remove(index - 1);
    }
    Some(lines.join("\n"))
}

fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate(text: &str, max_chars: usize) -> String {
    text.chars().take(max_chars).collect()
}

fn agent_name(raw: &str) -> String {
    let name = truncate(&single_line(raw), 40);
    if name.is_empty() || name.eq_ignore_ascii_case(PERSON) {
        "Agent".to_string()
    } else {
        name
    }
}

fn title_from_path(path: &str) -> String {
    let stem = title_fallback_from_path(path).replace(['-', '_'], " ");
    let mut characters = stem.chars();
    match characters.next() {
        Some(first) => first.to_uppercase().chain(characters).collect(),
        None => stem,
    }
}

/// Where the list of one notes folder is kept, inside `state_dir`.
pub fn agent_writes_path(state_dir: &Path, root_dir: &Path) -> PathBuf {
    let canonical = dunce::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
    let hash = crate::storage::sha256_hex(canonical.to_string_lossy().as_bytes());
    state_dir.join(format!("agent_writes_{}.json", &hash[..16]))
}
