use chrono::{DateTime, Utc};
use parking_lot::{Condvar, Mutex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

use crate::SecondBrainError;
use crate::project::validate_project_slug;
use crate::secrets::{
    ALLOW_NONSECRET_MARKER, ScanOptions, SecretFinding, scan_filename, scan_text,
};

const WINDOWS_RESERVED_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

static CONFLICT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedNotePath {
    /// Forward-slash relative path inside `notes/`, e.g. `shared/notes/hello.md`
    /// or `projects/demo/memory/decisions.md`.
    pub relative_path: String,
    pub absolute_path: PathBuf,
    pub project: Option<String>,
    pub folder: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct NoteFrontmatter {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_by: Option<String>,
    /// The kind of PC it was changed on, once the notes are on two PCs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_on: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conflict_of: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_yaml::Value>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParsedNote {
    pub frontmatter: NoteFrontmatter,
    pub title: String,
    pub body: String,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteDocument {
    pub path: String,
    pub project: Option<String>,
    pub folder: String,
    pub title: String,
    pub tags: Vec<String>,
    pub updated: Option<String>,
    pub updated_by: Option<String>,
    pub updated_on: Option<String>,
    pub conflict_of: Option<String>,
    pub revision: String,
    pub content: String,
    pub truncated: bool,
    pub total_chars: usize,
}

#[derive(Debug, Clone)]
pub struct WriteNoteRequest {
    pub path: String,
    pub title: String,
    pub tags: Vec<String>,
    pub content: String,
    pub project: Option<String>,
    pub expected_revision: Option<String>,
    pub updated_by: Option<String>,
    pub active_project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum WriteNoteResult {
    Written {
        path: String,
        revision: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        conflict_backup_path: Option<String>,
    },
    RevisionConflict {
        path: String,
        current_revision: String,
        current_content: String,
    },
}

#[derive(Debug, Clone)]
pub struct AppendNoteRequest {
    pub path: String,
    pub content: String,
    pub heading: Option<String>,
    pub project: Option<String>,
    pub updated_by: Option<String>,
    pub active_project: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppendNoteResult {
    pub path: String,
    pub revision: String,
    pub created: bool,
}

#[derive(Debug, Clone)]
pub struct CreateNoteRequest {
    pub title: String,
    pub project: Option<String>,
    pub folder: Option<String>,
    pub tags: Vec<String>,
    pub content: String,
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateNoteResult {
    pub path: String,
    pub title: String,
    pub project: Option<String>,
    pub revision: String,
}

#[derive(Debug, Clone)]
pub struct MoveNoteRequest {
    pub source_path: String,
    pub target_project: Option<String>,
    pub target_folder: Option<String>,
    pub updated_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MoveNoteResult {
    pub source_path: String,
    pub destination_path: String,
    pub target_project: Option<String>,
    pub revision: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConflictNote {
    pub path: String,
    pub conflict_of: Option<String>,
    pub project: Option<String>,
    pub title: String,
    pub updated: Option<String>,
}

/// Manages per-path in-process locks paired with cross-process OS file locks
/// stored outside `notes/` so lock files never pollute the Markdown repository.
pub struct PathLockManager {
    in_process: Arc<InProcessLockTable>,
    lock_dir: PathBuf,
}

struct InProcessLockTable {
    locked_paths: Mutex<HashSet<String>>,
    unlocked_signal: Condvar,
}

pub struct PathLockGuard {
    os_lock_file: Option<File>,
    in_process: Arc<InProcessLockTable>,
    lock_key: String,
}

impl Drop for PathLockGuard {
    fn drop(&mut self) {
        // Release the OS file lock before waking up waiting in-process threads.
        drop(self.os_lock_file.take());
        let mut locked = self.in_process.locked_paths.lock();
        locked.remove(&self.lock_key);
        self.in_process.unlocked_signal.notify_all();
    }
}

pub(crate) const MAX_NOTE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_NOTE_PATH_CHARS: usize = 240;
const MAX_NOTE_PATH_SEGMENTS: usize = 10;

pub(crate) fn create_private_dir_all(dir: &Path) -> Result<(), SecondBrainError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| SecondBrainError::Io {
                path: dir.to_path_buf(),
                source: error,
            })?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|error| SecondBrainError::Io {
            path: dir.to_path_buf(),
            source: error,
        })?;
    }
    Ok(())
}

pub(crate) fn ensure_note_size_within_limit(byte_len: u64) -> Result<(), SecondBrainError> {
    if byte_len > MAX_NOTE_BYTES {
        return Err(SecondBrainError::InvalidArguments(format!(
            "Note file exceeds maximum supported size of {} MiB",
            MAX_NOTE_BYTES / (1024 * 1024)
        )));
    }
    Ok(())
}

fn write_bounded_note_file(target_path: &Path, bytes: &[u8]) -> Result<(), SecondBrainError> {
    ensure_note_size_within_limit(bytes.len() as u64)?;
    atomic_write_file(target_path, bytes)
}

pub(crate) fn read_bounded_note_bytes(path: &Path) -> Result<Vec<u8>, SecondBrainError> {
    use std::io::Read as _;

    let metadata = fs::symlink_metadata(path).map_err(|error| SecondBrainError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Err(SecondBrainError::PathOutsideNotesDir(
            path.display().to_string(),
        ));
    }
    ensure_note_size_within_limit(metadata.len())?;
    let file = File::open(path).map_err(|error| SecondBrainError::Io {
        path: path.to_path_buf(),
        source: error,
    })?;
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_NOTE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| SecondBrainError::Io {
            path: path.to_path_buf(),
            source: error,
        })?;
    ensure_note_size_within_limit(bytes.len() as u64)?;
    Ok(bytes)
}

impl PathLockManager {
    pub fn new(lock_dir: PathBuf) -> Result<Self, SecondBrainError> {
        create_private_dir_all(&lock_dir)?;
        Ok(Self {
            in_process: Arc::new(InProcessLockTable {
                locked_paths: Mutex::new(HashSet::new()),
                unlocked_signal: Condvar::new(),
            }),
            lock_dir,
        })
    }

    pub fn acquire(
        &self,
        normalized_relative_path: &str,
    ) -> Result<PathLockGuard, SecondBrainError> {
        let lock_key = normalized_relative_path.to_ascii_lowercase();
        {
            let mut locked = self.in_process.locked_paths.lock();
            while locked.contains(&lock_key) {
                self.in_process.unlocked_signal.wait(&mut locked);
            }
            locked.insert(lock_key.clone());
        }

        let digest = sha256_hex(lock_key.as_bytes());
        let lock_file_path = self.lock_dir.join(format!("{}.lock", &digest[..32]));
        let mut options = OpenOptions::new();
        options.create(true).read(true).write(true).truncate(false);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let lock_file_result = options.open(&lock_file_path).and_then(|file| {
            file.lock()?;
            Ok(file)
        });

        match lock_file_result {
            Ok(lock_file) => Ok(PathLockGuard {
                os_lock_file: Some(lock_file),
                in_process: self.in_process.clone(),
                lock_key,
            }),
            Err(error) => {
                let mut locked = self.in_process.locked_paths.lock();
                locked.remove(&lock_key);
                self.in_process.unlocked_signal.notify_all();
                Err(SecondBrainError::Io {
                    path: lock_file_path,
                    source: error,
                })
            }
        }
    }

    /// Acquires two path locks in deterministic sorted order to prevent deadlocks
    /// during concurrent moves between two notes.
    pub fn acquire_pair(
        &self,
        first_path: &str,
        second_path: &str,
    ) -> Result<(PathLockGuard, Option<PathLockGuard>), SecondBrainError> {
        let first_key = first_path.to_ascii_lowercase();
        let second_key = second_path.to_ascii_lowercase();
        if first_key == second_key {
            return Ok((self.acquire(first_path)?, None));
        }
        if first_key < second_key {
            let first_guard = self.acquire(first_path)?;
            let second_guard = self.acquire(second_path)?;
            Ok((first_guard, Some(second_guard)))
        } else {
            let second_guard = self.acquire(second_path)?;
            let first_guard = self.acquire(first_path)?;
            Ok((first_guard, Some(second_guard)))
        }
    }
}

pub fn ensure_notes_layout(root_dir: &Path) -> Result<PathBuf, SecondBrainError> {
    let notes_dir = root_dir.join("notes");
    create_private_dir_all(&notes_dir.join("shared"))?;
    create_private_dir_all(&notes_dir.join("projects"))?;
    Ok(notes_dir)
}

/// Resolves a caller-provided write path against explicit `project` and detected
/// `active_project`, enforcing cross-project write protection.
pub fn resolve_write_target_path(
    raw_path: &str,
    explicit_project: Option<&str>,
    active_project: Option<&str>,
) -> Result<String, SecondBrainError> {
    let normalized = raw_path.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(SecondBrainError::InvalidPath(
            "Note path must not be empty".to_string(),
        ));
    }

    if let Some(slug) = explicit_project {
        validate_project_slug(slug)?;
    }

    if normalized.starts_with("shared/") {
        if let Some(slug) = explicit_project {
            return Err(SecondBrainError::CrossProjectWriteDenied {
                target_project: "shared".to_string(),
                requested_project: Some(slug.to_string()),
            });
        }
        return Ok(normalized);
    }

    if let Some(rest) = normalized.strip_prefix("projects/") {
        let Some((path_slug, _)) = rest.split_once('/') else {
            return Err(SecondBrainError::InvalidPath(format!(
                "Project note path must include a project slug and filename: {raw_path}"
            )));
        };
        validate_project_slug(path_slug)?;

        if let Some(requested_slug) = explicit_project {
            if requested_slug != path_slug {
                return Err(SecondBrainError::CrossProjectWriteDenied {
                    target_project: path_slug.to_string(),
                    requested_project: Some(requested_slug.to_string()),
                });
            }
        } else if let Some(current_slug) = active_project {
            if current_slug != path_slug {
                return Err(SecondBrainError::CrossProjectWriteDenied {
                    target_project: path_slug.to_string(),
                    requested_project: None,
                });
            }
        } else {
            return Err(SecondBrainError::CrossProjectWriteDenied {
                target_project: path_slug.to_string(),
                requested_project: None,
            });
        }
        return Ok(normalized);
    }

    // Short relative path without `shared/` or `projects/<slug>/` prefix.
    if let Some(slug) = explicit_project.or(active_project) {
        validate_project_slug(slug)?;
        Ok(format!("projects/{slug}/{normalized}"))
    } else {
        Err(SecondBrainError::ProjectRequiredForWrite)
    }
}

pub(crate) struct ParsedRelativeNotePath {
    pub relative_path: String,
    pub project: Option<String>,
    pub folder: String,
    pub segments: Vec<String>,
}

fn is_windows_reserved_stem(stem: &str) -> bool {
    let folded: String = stem
        .chars()
        .map(|character| match character {
            '\u{00b9}' => '1',
            '\u{00b2}' => '2',
            '\u{00b3}' => '3',
            other => other.to_ascii_uppercase(),
        })
        .collect();
    WINDOWS_RESERVED_NAMES.contains(&folded.as_str())
}

pub(crate) fn parse_relative_note_path(
    raw_relative_path: &str,
) -> Result<ParsedRelativeNotePath, SecondBrainError> {
    if raw_relative_path.is_empty()
        || raw_relative_path.contains('\0')
        || raw_relative_path.chars().any(char::is_control)
    {
        return Err(SecondBrainError::InvalidPath(
            "Note path contains invalid characters".to_string(),
        ));
    }

    let trimmed = raw_relative_path.trim();
    if trimmed.len() > MAX_NOTE_PATH_CHARS {
        return Err(SecondBrainError::InvalidPath(format!(
            "Note path exceeds maximum length of {MAX_NOTE_PATH_CHARS} characters"
        )));
    }
    if trimmed.starts_with('/')
        || trimmed.starts_with('\\')
        || trimmed.contains(':')
        || Path::new(trimmed).is_absolute()
    {
        return Err(SecondBrainError::PathOutsideNotesDir(trimmed.to_string()));
    }

    let normalized_slashes = trimmed.replace('\\', "/");
    let mut segments: Vec<String> = Vec::new();
    for segment in normalized_slashes.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return Err(SecondBrainError::PathOutsideNotesDir(trimmed.to_string()));
        }
        if segment.starts_with('.') {
            return Err(SecondBrainError::InvalidPath(format!(
                "Hidden files or directories are not allowed in notes: {trimmed}"
            )));
        }
        if segment.ends_with(' ') || segment.ends_with('.') {
            return Err(SecondBrainError::InvalidPath(format!(
                "Note path segment must not end with a space or period: {trimmed}"
            )));
        }
        if segment
            .chars()
            .any(|character| matches!(character, '<' | '>' | ':' | '"' | '|' | '?' | '*'))
        {
            return Err(SecondBrainError::InvalidPath(format!(
                "Note path contains unsupported filename characters: {trimmed}"
            )));
        }
        let stem = segment.split('.').next().unwrap_or(segment);
        if is_windows_reserved_stem(stem) {
            return Err(SecondBrainError::InvalidPath(format!(
                "Note path uses a reserved filename: {trimmed}"
            )));
        }
        segments.push(segment.to_string());
        if segments.len() > MAX_NOTE_PATH_SEGMENTS {
            return Err(SecondBrainError::InvalidPath(format!(
                "Note path exceeds maximum depth of {MAX_NOTE_PATH_SEGMENTS} segments"
            )));
        }
    }

    let segment_refs: Vec<&str> = segments.iter().map(String::as_str).collect();
    let (project, folder) = match segment_refs.as_slice() {
        ["shared", rest @ ..] if !rest.is_empty() => {
            let folder = if rest.len() >= 2 {
                rest[0].to_string()
            } else {
                String::new()
            };
            (None, folder)
        }
        ["projects", slug, rest @ ..] if !rest.is_empty() => {
            validate_project_slug(slug)?;
            let folder = if rest.len() >= 2 {
                rest[0].to_string()
            } else {
                String::new()
            };
            (Some((*slug).to_string()), folder)
        }
        _ => {
            return Err(SecondBrainError::PathOutsideNotesDir(format!(
                "Note path must live under shared/ or projects/<slug>/: {trimmed}"
            )));
        }
    };

    let relative_path = segments.join("/");
    let filename_findings = scan_filename(&relative_path);
    if !filename_findings.is_empty() {
        return Err(SecondBrainError::SecretDetected {
            findings: filename_findings,
        });
    }

    if !relative_path.to_ascii_lowercase().ends_with(".md") {
        return Err(SecondBrainError::InvalidPath(format!(
            "Notes must use the .md extension: {relative_path}"
        )));
    }

    Ok(ParsedRelativeNotePath {
        relative_path,
        project,
        folder,
        segments,
    })
}

/// Validates and confines a relative note path strictly inside `<root>/notes/`
/// under either `shared/` or `projects/<slug>/`. Rejects absolute paths, `..`,
/// hidden files/directories, non-Markdown extensions, Windows reserved names,
/// and all symlinks inside `notes/`.
pub fn validate_note_path(
    notes_dir: &Path,
    raw_relative_path: &str,
) -> Result<ValidatedNotePath, SecondBrainError> {
    let parsed = parse_relative_note_path(raw_relative_path)?;

    let notes_dir_metadata =
        fs::symlink_metadata(notes_dir).map_err(|error| SecondBrainError::Io {
            path: notes_dir.to_path_buf(),
            source: error,
        })?;
    if notes_dir_metadata.file_type().is_symlink() {
        return Err(SecondBrainError::PathOutsideNotesDir(parsed.relative_path));
    }

    let canonical_notes_dir =
        dunce::canonicalize(notes_dir).map_err(|error| SecondBrainError::Io {
            path: notes_dir.to_path_buf(),
            source: error,
        })?;

    let mut absolute_path = canonical_notes_dir.clone();
    for segment in &parsed.segments {
        absolute_path.push(segment);
        if let Ok(metadata) = fs::symlink_metadata(&absolute_path)
            && metadata.file_type().is_symlink()
        {
            return Err(SecondBrainError::PathOutsideNotesDir(parsed.relative_path));
        }
    }

    // Double-check normalized components and canonical existing ancestor stay inside `notes/`.
    for component in Path::new(&parsed.relative_path).components() {
        if !matches!(component, Component::Normal(_)) {
            return Err(SecondBrainError::PathOutsideNotesDir(parsed.relative_path));
        }
    }

    let mut ancestor = absolute_path.as_path();
    while !ancestor.exists() {
        let Some(parent) = ancestor.parent() else {
            return Err(SecondBrainError::PathOutsideNotesDir(parsed.relative_path));
        };
        ancestor = parent;
    }
    let canonical_ancestor = dunce::canonicalize(ancestor)
        .map_err(|_| SecondBrainError::PathOutsideNotesDir(parsed.relative_path.clone()))?;
    if !canonical_ancestor.starts_with(&canonical_notes_dir) {
        return Err(SecondBrainError::PathOutsideNotesDir(parsed.relative_path));
    }

    Ok(ValidatedNotePath {
        relative_path: parsed.relative_path,
        absolute_path,
        project: parsed.project,
        folder: parsed.folder,
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn now_rfc3339() -> String {
    let now: DateTime<Utc> = SystemTime::now().into();
    now.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

pub fn today_journal_relative_path(project: Option<&str>) -> Result<String, SecondBrainError> {
    let now: DateTime<Utc> = SystemTime::now().into();
    let date_path = now.format("%Y/%m/%d.md");
    match project {
        Some(slug) => {
            validate_project_slug(slug)?;
            Ok(format!("projects/{slug}/journal/{date_path}"))
        }
        None => Ok(format!("shared/journal/{date_path}")),
    }
}

pub fn parse_markdown_note(
    raw_bytes: &[u8],
    fallback_title: &str,
    default_project: Option<&str>,
) -> Result<ParsedNote, SecondBrainError> {
    let revision = sha256_hex(raw_bytes);
    let raw_text = std::str::from_utf8(raw_bytes).map_err(|_| SecondBrainError::InvalidUtf8)?;
    let text = raw_text.strip_prefix('\u{feff}').unwrap_or(raw_text);

    let (mut frontmatter, body) = split_frontmatter(text)?;

    if frontmatter.project.is_none() {
        frontmatter.project = default_project.map(ToString::to_string);
    }

    let title = frontmatter
        .title
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string)
        .or_else(|| extract_first_markdown_heading(&body))
        .unwrap_or_else(|| fallback_title.to_string());

    Ok(ParsedNote {
        frontmatter,
        title,
        body,
        revision,
    })
}

fn split_frontmatter(text: &str) -> Result<(NoteFrontmatter, String), SecondBrainError> {
    let normalized = text.replace("\r\n", "\n");
    if !normalized.starts_with("---\n") {
        return Ok((NoteFrontmatter::default(), normalized));
    }

    let after_open = &normalized[4..];
    let mut offset = 0;
    let mut closing_range = None;

    for line in after_open.split_inclusive('\n') {
        let trimmed = line.trim_end_matches('\n');
        if trimmed == "---" || trimmed == "..." {
            closing_range = Some((offset, offset + line.len()));
            break;
        }
        offset += line.len();
    }

    let Some((yaml_end, body_start)) = closing_range else {
        return Ok((NoteFrontmatter::default(), normalized));
    };

    let yaml_slice = &after_open[..yaml_end];
    let body_slice = &after_open[body_start..];
    let frontmatter: NoteFrontmatter = if yaml_slice.trim().is_empty() {
        NoteFrontmatter::default()
    } else {
        serde_yaml::from_str(yaml_slice)
            .map_err(|error| SecondBrainError::FrontmatterParse(error.to_string()))?
    };

    let trimmed_body = body_slice.strip_prefix('\n').unwrap_or(body_slice);
    Ok((frontmatter, trimmed_body.to_string()))
}

fn extract_first_markdown_heading(body: &str) -> Option<String> {
    for line in body.lines() {
        let trimmed = line.trim();
        if let Some(heading) = trimmed.strip_prefix("# ") {
            let clean = heading.trim();
            if !clean.is_empty() {
                return Some(clean.to_string());
            }
        }
    }
    None
}

pub fn render_markdown_note(
    frontmatter: &NoteFrontmatter,
    body: &str,
) -> Result<String, SecondBrainError> {
    ensure_note_size_within_limit(body.len() as u64)?;
    let yaml = serde_yaml::to_string(frontmatter)
        .map_err(|error| SecondBrainError::FrontmatterParse(error.to_string()))?;
    let yaml_body = yaml.strip_prefix("---\n").unwrap_or(&yaml);
    let clean_body = body.replace("\r\n", "\n");
    let mut rendered = String::with_capacity(yaml_body.len() + clean_body.len() + 16);
    rendered.push_str("---\n");
    rendered.push_str(yaml_body);
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    rendered.push_str("---\n\n");
    rendered.push_str(clean_body.trim_start_matches('\n'));
    if !rendered.ends_with('\n') {
        rendered.push('\n');
    }
    ensure_note_size_within_limit(rendered.len() as u64)?;
    Ok(rendered)
}

pub fn read_note_from_disk(
    notes_dir: &Path,
    raw_path: &str,
    max_chars: Option<usize>,
) -> Result<NoteDocument, SecondBrainError> {
    let validated = validate_note_path(notes_dir, raw_path)?;
    if !validated.absolute_path.is_file() {
        return Err(SecondBrainError::NoteNotFound(validated.relative_path));
    }

    let bytes = read_bounded_note_bytes(&validated.absolute_path)?;
    let fallback_title = title_fallback_from_path(&validated.relative_path);
    let parsed = parse_markdown_note(&bytes, &fallback_title, validated.project.as_deref())?;

    let total_chars = parsed.body.chars().count();
    let (content, truncated) = match max_chars {
        Some(limit) if total_chars > limit => {
            let slice: String = parsed.body.chars().take(limit).collect();
            (slice, true)
        }
        _ => (parsed.body, false),
    };

    Ok(NoteDocument {
        path: validated.relative_path,
        project: validated.project,
        folder: validated.folder,
        title: parsed.title,
        tags: parsed.frontmatter.tags,
        updated: parsed.frontmatter.updated,
        updated_by: parsed.frontmatter.updated_by,
        updated_on: parsed.frontmatter.updated_on,
        conflict_of: parsed.frontmatter.conflict_of,
        revision: parsed.revision,
        content,
        truncated,
        total_chars,
    })
}

pub fn write_note_to_disk(
    notes_dir: &Path,
    lock_manager: &PathLockManager,
    request: &WriteNoteRequest,
    this_pc: Option<&str>,
) -> Result<WriteNoteResult, SecondBrainError> {
    let resolved_relative = resolve_write_target_path(
        &request.path,
        request.project.as_deref(),
        request.active_project.as_deref(),
    )?;
    let validated = validate_note_path(notes_dir, &resolved_relative)?;
    ensure_note_size_within_limit(request.content.len() as u64)?;

    let approved = approved_lines(&validated.absolute_path);
    scan_write_inputs(
        &validated.relative_path,
        &request.title,
        &request.tags,
        None,
        &request.content,
        &approved,
    )?;

    let _lock = lock_manager.acquire(&validated.relative_path)?;

    let mut pending_backup: Option<(Vec<u8>, ParsedNote)> = None;
    let mut existing_extra = BTreeMap::new();

    if validated.absolute_path.is_file() {
        let existing_bytes = read_bounded_note_bytes(&validated.absolute_path)?;
        let current_revision = sha256_hex(&existing_bytes);
        let fallback_title = title_fallback_from_path(&validated.relative_path);
        let existing_parsed = parse_markdown_note(
            &existing_bytes,
            &fallback_title,
            validated.project.as_deref(),
        )?;
        existing_extra = existing_parsed.frontmatter.extra.clone();

        match request.expected_revision.as_deref() {
            Some(expected) if expected != current_revision => {
                return Ok(WriteNoteResult::RevisionConflict {
                    path: validated.relative_path,
                    current_revision,
                    current_content: existing_parsed.body,
                });
            }
            Some(_) => {}
            None => {
                pending_backup = Some((existing_bytes, existing_parsed));
            }
        }
    }

    let frontmatter = NoteFrontmatter {
        title: Some(request.title.trim().to_string()),
        project: validated.project.clone(),
        tags: normalize_tags(&request.tags),
        updated: Some(now_rfc3339()),
        updated_by: request
            .updated_by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string),
        updated_on: this_pc.map(ToString::to_string),
        conflict_of: None,
        extra: existing_extra,
    };

    let rendered = render_markdown_note(&frontmatter, &request.content)?;
    scan_rendered_markdown(&validated.relative_path, &rendered, &approved)?;

    // Only write the conflict backup after the new note passes size and secret
    // validation so a rejected write never leaves an orphaned backup behind.
    let conflict_backup_path = match pending_backup {
        Some((existing_bytes, existing_parsed)) => Some(create_conflict_backup(
            notes_dir,
            &validated,
            &existing_bytes,
            &existing_parsed,
            request.updated_by.as_deref(),
        )?),
        None => None,
    };

    let revision = sha256_hex(rendered.as_bytes());
    write_bounded_note_file(&validated.absolute_path, rendered.as_bytes())?;

    Ok(WriteNoteResult::Written {
        path: validated.relative_path,
        revision,
        conflict_backup_path,
    })
}

pub fn append_note_to_disk(
    notes_dir: &Path,
    lock_manager: &PathLockManager,
    request: &AppendNoteRequest,
    this_pc: Option<&str>,
) -> Result<AppendNoteResult, SecondBrainError> {
    let resolved_relative = resolve_write_target_path(
        &request.path,
        request.project.as_deref(),
        request.active_project.as_deref(),
    )?;
    let validated = validate_note_path(notes_dir, &resolved_relative)?;
    ensure_note_size_within_limit(request.content.len() as u64)?;

    let approved = approved_lines(&validated.absolute_path);
    scan_write_inputs(
        &validated.relative_path,
        "",
        &[],
        request.heading.as_deref(),
        &request.content,
        &HashSet::new(),
    )?;

    let _lock = lock_manager.acquire(&validated.relative_path)?;

    let fallback_title = title_fallback_from_path(&validated.relative_path);
    let updated_by = request
        .updated_by
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(ToString::to_string);

    let (mut frontmatter, new_body, created) = if validated.absolute_path.is_file() {
        let existing_bytes = read_bounded_note_bytes(&validated.absolute_path)?;
        let parsed = parse_markdown_note(
            &existing_bytes,
            &fallback_title,
            validated.project.as_deref(),
        )?;
        let merged_body =
            append_markdown_section(&parsed.body, request.heading.as_deref(), &request.content);
        (parsed.frontmatter, merged_body, false)
    } else {
        let title = request
            .heading
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .unwrap_or(&fallback_title)
            .to_string();
        let frontmatter = NoteFrontmatter {
            title: Some(title),
            project: validated.project.clone(),
            tags: Vec::new(),
            updated: None,
            updated_by: None,
            updated_on: None,
            conflict_of: None,
            extra: BTreeMap::new(),
        };
        let initial_body =
            append_markdown_section("", request.heading.as_deref(), &request.content);
        (frontmatter, initial_body, true)
    };

    if frontmatter.title.is_none() {
        frontmatter.title = Some(fallback_title);
    }
    if frontmatter.project.is_none() {
        frontmatter.project = validated.project.clone();
    }
    frontmatter.updated = Some(now_rfc3339());
    if updated_by.is_some() {
        frontmatter.updated_by = updated_by;
    }
    frontmatter.updated_on = this_pc.map(ToString::to_string);

    let rendered = render_markdown_note(&frontmatter, &new_body)?;
    scan_rendered_markdown(&validated.relative_path, &rendered, &approved)?;
    let revision = sha256_hex(rendered.as_bytes());
    write_bounded_note_file(&validated.absolute_path, rendered.as_bytes())?;

    Ok(AppendNoteResult {
        path: validated.relative_path,
        revision,
        created,
    })
}

fn append_markdown_section(existing_body: &str, heading: Option<&str>, addition: &str) -> String {
    let normalized_existing = existing_body.replace("\r\n", "\n");
    let clean_addition = addition.replace("\r\n", "\n").trim().to_string();
    let clean_heading = heading.map(str::trim).filter(|value| !value.is_empty());

    match clean_heading {
        None => {
            let trimmed_existing = normalized_existing.trim_end();
            if trimmed_existing.is_empty() {
                format!("{clean_addition}\n")
            } else {
                format!("{trimmed_existing}\n\n{clean_addition}\n")
            }
        }
        Some(target_heading) => {
            let lines: Vec<&str> = normalized_existing.lines().collect();
            let mut found_section: Option<(usize, usize)> = None;

            for (index, line) in lines.iter().enumerate() {
                if let Some((level, title)) = parse_atx_heading(line)
                    && title.eq_ignore_ascii_case(target_heading)
                {
                    let mut insert_at = lines.len();
                    for (sub_index, sub_line) in lines.iter().enumerate().skip(index + 1) {
                        if let Some((next_level, _)) = parse_atx_heading(sub_line)
                            && next_level <= level
                        {
                            insert_at = sub_index;
                            break;
                        }
                    }
                    found_section = Some((index, insert_at));
                    break;
                }
            }

            if let Some((_, mut insert_at)) = found_section {
                while insert_at > 0 && lines[insert_at - 1].trim().is_empty() {
                    insert_at -= 1;
                }
                let before = lines[..insert_at].join("\n");
                let after = lines[insert_at..].join("\n");
                let after_trimmed = after.trim_start_matches('\n');
                if after_trimmed.is_empty() {
                    format!("{before}\n\n{clean_addition}\n")
                } else {
                    format!("{before}\n\n{clean_addition}\n\n{after_trimmed}\n")
                }
            } else {
                let trimmed_existing = normalized_existing.trim_end();
                if trimmed_existing.is_empty() {
                    format!("## {target_heading}\n\n{clean_addition}\n")
                } else {
                    format!("{trimmed_existing}\n\n## {target_heading}\n\n{clean_addition}\n")
                }
            }
        }
    }
}

fn parse_atx_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim();
    let hashes = trimmed.bytes().take_while(|&byte| byte == b'#').count();
    if hashes == 0 || hashes > 6 {
        return None;
    }
    let rest = trimmed.get(hashes..)?;
    if !rest.starts_with(' ') {
        return None;
    }
    Some((hashes, rest.trim().trim_end_matches('#').trim()))
}

fn create_conflict_backup(
    notes_dir: &Path,
    original: &ValidatedNotePath,
    existing_bytes: &[u8],
    existing_parsed: &ParsedNote,
    updated_by: Option<&str>,
) -> Result<String, SecondBrainError> {
    let now: DateTime<Utc> = SystemTime::now().into();
    let timestamp = now.format("%Y%m%d-%H%M%S");
    let sequence = CONFLICT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let agent_tag = sanitize_agent_label(updated_by.unwrap_or("unknown"));

    let stem_path = original
        .relative_path
        .strip_suffix(".md")
        .unwrap_or(&original.relative_path);
    let backup_relative = format!("{stem_path}.conflict-{timestamp}-{agent_tag}-{sequence}.md");
    let validated_backup = validate_note_path(notes_dir, &backup_relative)?;

    let mut backup_frontmatter = existing_parsed.frontmatter.clone();
    backup_frontmatter.conflict_of = Some(original.relative_path.clone());
    if backup_frontmatter.title.is_none() {
        backup_frontmatter.title = Some(existing_parsed.title.clone());
    }
    match render_markdown_note(&backup_frontmatter, &existing_parsed.body) {
        Ok(rendered_backup) => {
            write_bounded_note_file(&validated_backup.absolute_path, rendered_backup.as_bytes())?;
        }
        Err(_) => {
            write_bounded_note_file(&validated_backup.absolute_path, existing_bytes)?;
        }
    }

    Ok(validated_backup.relative_path)
}

fn sanitize_agent_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
        })
        .take(24)
        .map(|character| character.to_ascii_lowercase())
        .collect();
    if cleaned.is_empty() {
        "agent".to_string()
    } else {
        cleaned
    }
}

fn scan_write_inputs(
    relative_path: &str,
    title: &str,
    tags: &[String],
    heading: Option<&str>,
    content: &str,
    approved: &HashSet<String>,
) -> Result<(), SecondBrainError> {
    let options = ScanOptions {
        allow_inline_override: false,
    };

    let mut findings = scan_filename(relative_path);
    findings.extend(scan_text(title, options));
    for tag in tags {
        findings.extend(scan_text(tag, options));
    }
    if let Some(heading_text) = heading {
        findings.extend(scan_text(heading_text, options));
    }
    findings.extend(scan_except_approved(content, approved));

    if !findings.is_empty() {
        return Err(SecondBrainError::SecretDetected { findings });
    }
    Ok(())
}

fn normalize_tags(tags: &[String]) -> Vec<String> {
    let mut normalized = Vec::new();
    for tag in tags {
        let cleaned = tag.trim().to_ascii_lowercase();
        if !cleaned.is_empty() && !normalized.contains(&cleaned) {
            normalized.push(cleaned);
        }
    }
    normalized
}

pub fn title_fallback_from_path(relative_path: &str) -> String {
    Path::new(relative_path)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Untitled")
        .to_string()
}

fn scan_rendered_markdown(
    relative_path: &str,
    rendered: &str,
    approved: &HashSet<String>,
) -> Result<(), SecondBrainError> {
    let mut findings = scan_filename(relative_path);
    findings.extend(scan_except_approved(rendered, approved));
    if !findings.is_empty() {
        return Err(SecondBrainError::SecretDetected { findings });
    }
    Ok(())
}

/// The lines of the note on disk that the person marked as not being a secret.
/// They can stay, but a write can not add new ones.
fn approved_lines(path: &Path) -> HashSet<String> {
    let Ok(bytes) = read_bounded_note_bytes(path) else {
        return HashSet::new();
    };
    String::from_utf8_lossy(&bytes)
        .lines()
        .filter(|line| line.contains(ALLOW_NONSECRET_MARKER))
        .map(ToString::to_string)
        .collect()
}

fn scan_except_approved(text: &str, approved: &HashSet<String>) -> Vec<SecretFinding> {
    let mut findings = scan_text(
        text,
        ScanOptions {
            allow_inline_override: false,
        },
    );
    if !approved.is_empty() {
        let lines = text.lines().collect::<Vec<_>>();
        findings.retain(|finding| {
            finding
                .line
                .checked_sub(1)
                .and_then(|index| lines.get(index))
                .is_none_or(|line| !approved.contains(*line))
        });
    }
    findings
}

/// Writes `text`, or removes the file without it, when the file still has the
/// revision in `expected`. `None` stands for a file that is not there.
pub(crate) fn replace_if_unchanged(
    path: &Path,
    expected: Option<&str>,
    text: Option<&str>,
) -> Result<bool, SecondBrainError> {
    let io_error = |source| SecondBrainError::Io {
        path: path.to_path_buf(),
        source,
    };
    let current = if path.try_exists().map_err(io_error)? {
        Some(sha256_hex(&read_bounded_note_bytes(path)?))
    } else {
        None
    };
    if current.as_deref() != expected {
        return Ok(false);
    }
    match text {
        Some(text) => write_bounded_note_file(path, text.as_bytes())?,
        None if current.is_some() => fs::remove_file(path).map_err(io_error)?,
        None => {}
    }
    Ok(true)
}

pub fn atomic_write_file(target_path: &Path, bytes: &[u8]) -> Result<(), SecondBrainError> {
    let Some(parent_dir) = target_path.parent() else {
        return Err(SecondBrainError::InvalidPath(
            target_path.display().to_string(),
        ));
    };
    if let Ok(existing_metadata) = fs::symlink_metadata(target_path)
        && existing_metadata.file_type().is_symlink()
    {
        return Err(SecondBrainError::PathOutsideNotesDir(
            target_path.display().to_string(),
        ));
    }
    create_private_dir_all(parent_dir)?;

    let temp_name = format!(".sb-tmp-{}", Uuid::new_v4().simple());
    let temp_path = parent_dir.join(temp_name);

    let write_result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.mode(0o600);
        }
        let mut temp_file = options.open(&temp_path)?;
        temp_file.write_all(bytes)?;
        temp_file.sync_all()?;
        Ok(())
    })();

    if let Err(error) = write_result {
        if let Err(remove_error) = fs::remove_file(&temp_path) {
            log::warn!(
                "Failed to clean up temporary note file {}: {remove_error}",
                temp_path.display()
            );
        }
        return Err(SecondBrainError::Io {
            path: temp_path,
            source: error,
        });
    }

    // On Windows, concurrent readers or filesystem watchers can briefly hold a
    // share handle on the target file, causing transient PermissionDenied or
    // ERROR_SHARING_VIOLATION (32) / ERROR_LOCK_VIOLATION (33) during rename.
    let mut last_error = None;
    for attempt in 0..10 {
        match fs::rename(&temp_path, target_path) {
            Ok(()) => return Ok(()),
            Err(error)
                if cfg!(windows)
                    && (error.kind() == std::io::ErrorKind::PermissionDenied
                        || matches!(error.raw_os_error(), Some(32 | 33)))
                    && attempt < 9 =>
            {
                last_error = Some(error);
                std::thread::sleep(Duration::from_millis(5 * (attempt as u64 + 1)));
            }
            Err(error) => {
                last_error = Some(error);
                break;
            }
        }
    }

    if let Err(remove_error) = fs::remove_file(&temp_path) {
        log::warn!(
            "Failed to clean up temporary note file {}: {remove_error}",
            temp_path.display()
        );
    }

    Err(SecondBrainError::Io {
        path: target_path.to_path_buf(),
        source: last_error
            .unwrap_or_else(|| std::io::Error::other("Atomic rename failed after retries")),
    })
}

pub fn slugify_title(title: &str) -> String {
    let mut slug = String::with_capacity(title.len().min(64));
    let mut last_was_dash = true;

    for character in title.chars() {
        let folded = match character {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => {
                Some('a')
            }
            'ç' | 'Ç' => Some('c'),
            'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => Some('e'),
            'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => Some('i'),
            'ñ' | 'Ñ' => Some('n'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => {
                Some('o')
            }
            'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => Some('u'),
            'ý' | 'ÿ' | 'Ý' => Some('y'),
            other if other.is_ascii_alphanumeric() => Some(other.to_ascii_lowercase()),
            _ => None,
        };

        if let Some(ascii) = folded {
            slug.push(ascii);
            last_was_dash = false;
        } else if !last_was_dash {
            slug.push('-');
            last_was_dash = true;
        }

        if slug.len() >= 64 {
            break;
        }
    }

    let trimmed = slug.trim_matches('-').to_string();
    if trimmed.is_empty() {
        return "untitled".to_string();
    }

    if is_windows_reserved_stem(&trimmed) {
        format!("note-{trimmed}")
    } else {
        trimmed
    }
}

pub fn create_note_on_disk(
    notes_dir: &Path,
    lock_manager: &PathLockManager,
    request: &CreateNoteRequest,
    this_pc: Option<&str>,
) -> Result<CreateNoteResult, SecondBrainError> {
    let trimmed_title = request.title.trim();
    if trimmed_title.is_empty() {
        return Err(SecondBrainError::InvalidArguments(
            "Note title must not be empty".to_string(),
        ));
    }

    if let Some(slug) = request.project.as_deref() {
        validate_project_slug(slug)?;
    }

    let folder_segment = request
        .folder
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .unwrap_or("notes")
        .replace('\\', "/");
    let clean_folder = folder_segment.trim_matches('/');

    let base_slug = slugify_title(trimmed_title);
    let scope_prefix = match request.project.as_deref() {
        Some(slug) => format!("projects/{slug}"),
        None => "shared".to_string(),
    };

    // Scan title, tags, and body once before attempting to allocate a filename.
    let first_candidate = if clean_folder.is_empty() {
        format!("{scope_prefix}/{base_slug}.md")
    } else {
        format!("{scope_prefix}/{clean_folder}/{base_slug}.md")
    };
    validate_note_path(notes_dir, &first_candidate)?;
    ensure_note_size_within_limit(request.content.len() as u64)?;
    scan_write_inputs(
        &first_candidate,
        trimmed_title,
        &request.tags,
        None,
        &request.content,
        &HashSet::new(),
    )?;

    let frontmatter = NoteFrontmatter {
        title: Some(trimmed_title.to_string()),
        project: request.project.clone(),
        tags: normalize_tags(&request.tags),
        updated: Some(now_rfc3339()),
        updated_by: request
            .updated_by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(ToString::to_string),
        updated_on: this_pc.map(ToString::to_string),
        conflict_of: None,
        extra: BTreeMap::new(),
    };
    let rendered = render_markdown_note(&frontmatter, &request.content)?;
    scan_rendered_markdown(&first_candidate, &rendered, &HashSet::new())?;
    let revision = sha256_hex(rendered.as_bytes());

    for attempt in 1u32..=10_000 {
        let filename = if attempt == 1 {
            format!("{base_slug}.md")
        } else {
            format!("{base_slug}-{attempt}.md")
        };
        let candidate_relative = if clean_folder.is_empty() {
            format!("{scope_prefix}/{filename}")
        } else {
            format!("{scope_prefix}/{clean_folder}/{filename}")
        };
        let validated = validate_note_path(notes_dir, &candidate_relative)?;
        let _lock = lock_manager.acquire(&validated.relative_path)?;
        if validated.absolute_path.exists() {
            continue;
        }
        write_bounded_note_file(&validated.absolute_path, rendered.as_bytes())?;
        return Ok(CreateNoteResult {
            path: validated.relative_path,
            title: trimmed_title.to_string(),
            project: validated.project,
            revision,
        });
    }

    Err(SecondBrainError::InvalidPath(format!(
        "Could not allocate unique filename for title '{trimmed_title}'"
    )))
}

pub fn move_note_on_disk(
    notes_dir: &Path,
    lock_manager: &PathLockManager,
    request: &MoveNoteRequest,
    this_pc: Option<&str>,
) -> Result<MoveNoteResult, SecondBrainError> {
    let source = validate_note_path(notes_dir, &request.source_path)?;
    if let Some(slug) = request.target_project.as_deref() {
        validate_project_slug(slug)?;
    }

    let source_subpath = strip_scope_prefix(&source.relative_path)?;
    let destination_subpath = match request
        .target_folder
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        Some(target_folder) => {
            let clean_folder = target_folder.replace('\\', "/");
            let clean_folder = clean_folder.trim_matches('/');
            let file_name = Path::new(source_subpath)
                .file_name()
                .and_then(|name| name.to_str())
                .ok_or_else(|| SecondBrainError::InvalidPath(source.relative_path.clone()))?;
            if clean_folder.is_empty() {
                file_name.to_string()
            } else {
                format!("{clean_folder}/{file_name}")
            }
        }
        None => source_subpath.to_string(),
    };

    let target_prefix = match request.target_project.as_deref() {
        Some(slug) => format!("projects/{slug}"),
        None => "shared".to_string(),
    };
    let desired_relative = format!("{target_prefix}/{destination_subpath}");
    let desired_validated = validate_note_path(notes_dir, &desired_relative)?;

    if desired_validated.relative_path == source.relative_path {
        let _lock = lock_manager.acquire(&source.relative_path)?;
        if !source.absolute_path.is_file() {
            return Err(SecondBrainError::NoteNotFound(source.relative_path));
        }
        let bytes = read_bounded_note_bytes(&source.absolute_path)?;
        return Ok(MoveNoteResult {
            source_path: source.relative_path.clone(),
            destination_path: source.relative_path,
            target_project: source.project,
            revision: sha256_hex(&bytes),
        });
    }

    let desired_stem = desired_validated
        .relative_path
        .strip_suffix(".md")
        .unwrap_or(&desired_validated.relative_path);

    for attempt in 1u32..=10_000 {
        let candidate_relative = if attempt == 1 {
            desired_validated.relative_path.clone()
        } else {
            format!("{desired_stem}-{attempt}.md")
        };
        let candidate = validate_note_path(notes_dir, &candidate_relative)?;
        let _locks = lock_manager.acquire_pair(&source.relative_path, &candidate.relative_path)?;

        if !source.absolute_path.is_file() {
            return Err(SecondBrainError::NoteNotFound(source.relative_path));
        }
        if candidate.absolute_path.exists() {
            continue;
        }

        let source_bytes = read_bounded_note_bytes(&source.absolute_path)?;
        let fallback_title = title_fallback_from_path(&source.relative_path);
        let parsed =
            parse_markdown_note(&source_bytes, &fallback_title, source.project.as_deref())?;

        let mut updated_frontmatter = parsed.frontmatter;
        if updated_frontmatter.title.is_none() {
            updated_frontmatter.title = Some(parsed.title);
        }
        updated_frontmatter.project = candidate.project.clone();
        updated_frontmatter.updated = Some(now_rfc3339());
        updated_frontmatter.updated_on = this_pc.map(ToString::to_string);
        if let Some(updated_by) = request
            .updated_by
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            updated_frontmatter.updated_by = Some(updated_by.to_string());
        }

        let rendered = render_markdown_note(&updated_frontmatter, &parsed.body)?;
        scan_rendered_markdown(
            &candidate.relative_path,
            &rendered,
            &approved_lines(&source.absolute_path),
        )?;
        let revision = sha256_hex(rendered.as_bytes());

        // Write destination atomically before deleting source so a failure mid-move never loses text.
        write_bounded_note_file(&candidate.absolute_path, rendered.as_bytes())?;
        fs::remove_file(&source.absolute_path).map_err(|error| SecondBrainError::Io {
            path: source.absolute_path.clone(),
            source: error,
        })?;

        return Ok(MoveNoteResult {
            source_path: source.relative_path,
            destination_path: candidate.relative_path,
            target_project: candidate.project,
            revision,
        });
    }

    Err(SecondBrainError::InvalidPath(format!(
        "Could not allocate unique destination path for move of '{}'",
        source.relative_path
    )))
}

fn strip_scope_prefix(relative_path: &str) -> Result<&str, SecondBrainError> {
    if let Some(rest) = relative_path.strip_prefix("shared/") {
        return Ok(rest);
    }
    if let Some(rest) = relative_path.strip_prefix("projects/")
        && let Some((_, subpath)) = rest.split_once('/')
    {
        return Ok(subpath);
    }
    Err(SecondBrainError::PathOutsideNotesDir(
        relative_path.to_string(),
    ))
}

pub fn list_conflict_notes(notes_dir: &Path) -> Result<Vec<ConflictNote>, SecondBrainError> {
    let mut conflicts = Vec::new();
    let canonical_notes = dunce::canonicalize(notes_dir).map_err(|error| SecondBrainError::Io {
        path: notes_dir.to_path_buf(),
        source: error,
    })?;

    for entry in walkdir::WalkDir::new(&canonical_notes)
        .follow_links(false)
        .into_iter()
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("Skipping unreadable entry while scanning conflicts: {error}");
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(file_name) = entry.file_name().to_str() else {
            continue;
        };
        if !file_name.contains(".conflict-") || !file_name.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(&canonical_notes) else {
            continue;
        };
        let relative_str = relative.to_string_lossy().replace('\\', "/");
        let Ok(validated) = validate_note_path(&canonical_notes, &relative_str) else {
            continue;
        };
        let Ok(bytes) = read_bounded_note_bytes(&validated.absolute_path) else {
            continue;
        };
        let fallback_title = title_fallback_from_path(&validated.relative_path);
        if let Ok(parsed) =
            parse_markdown_note(&bytes, &fallback_title, validated.project.as_deref())
        {
            conflicts.push(ConflictNote {
                path: validated.relative_path,
                conflict_of: parsed.frontmatter.conflict_of,
                project: validated.project,
                title: parsed.title,
                updated: parsed.frontmatter.updated,
            });
        }
    }

    conflicts.sort_by(|left, right| left.path.cmp(&right.path));
    Ok(conflicts)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn rejects_paths_outside_notes_dir() {
        let root = TempDir::new().expect("temp root");
        let notes_dir = ensure_notes_layout(root.path()).expect("notes layout");

        let invalid_paths = [
            "../_meta/projects.yaml",
            "shared/../../secret.md",
            "/etc/passwd",
            "C:\\Windows\\System32\\drivers\\etc\\hosts",
            "\\\\server\\share\\note.md",
            "shared/.env",
            "shared/notes/file.txt",
            "other/notes/test.md",
            "projects/InvalidSlug/note.md",
            "shared/CON.md",
            "shared/COM\u{00b9}.md",
            "shared/LPT\u{00b3}.txt.md",
        ];

        for invalid in invalid_paths {
            assert!(
                validate_note_path(&notes_dir, invalid).is_err(),
                "expected path to be rejected: {invalid}"
            );
        }

        let valid = validate_note_path(&notes_dir, "projects/demo-app/notes/arch.md")
            .expect("valid note path");
        assert_eq!(valid.relative_path, "projects/demo-app/notes/arch.md");
        assert_eq!(valid.project.as_deref(), Some("demo-app"));
        assert_eq!(valid.folder, "notes");
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinks_inside_notes_dir_even_to_targets_inside_or_outside_root() {
        let root = TempDir::new().expect("temp root");
        let notes_dir = ensure_notes_layout(root.path()).expect("notes layout");
        let outside_file = root.path().join("outside.md");
        fs::write(&outside_file, "---\ntitle: Outside\n---\nSecret outside.\n")
            .expect("write outside");

        let shared_notes_dir = notes_dir.join("shared").join("notes");
        fs::create_dir_all(&shared_notes_dir).expect("create shared/notes");
        let symlink_note = shared_notes_dir.join("linked.md");
        std::os::unix::fs::symlink(&outside_file, &symlink_note).expect("create symlink");

        assert!(validate_note_path(&notes_dir, "shared/notes/linked.md").is_err());
        assert!(read_note_from_disk(&notes_dir, "shared/notes/linked.md", None).is_err());
    }

    #[test]
    fn frontmatter_round_trips_and_preserves_extra_fields() {
        let raw = "---\ntitle: Architecture\nproject: demo\ntags:\n  - rust\n  - sqlite\ncustom_field: keep-me\n---\n\nHello **world**.\n";
        let parsed = parse_markdown_note(raw.as_bytes(), "fallback", Some("demo")).expect("parse");
        assert_eq!(parsed.title, "Architecture");
        assert_eq!(parsed.frontmatter.tags, vec!["rust", "sqlite"]);
        assert!(parsed.frontmatter.extra.contains_key("custom_field"));

        let rendered = render_markdown_note(&parsed.frontmatter, &parsed.body).expect("render");
        let reparsed =
            parse_markdown_note(rendered.as_bytes(), "fallback", Some("demo")).expect("reparse");
        assert_eq!(reparsed.title, "Architecture");
        assert_eq!(reparsed.body.trim(), "Hello **world**.");
        assert!(reparsed.frontmatter.extra.contains_key("custom_field"));
    }

    #[test]
    fn append_under_existing_and_new_heading() {
        let initial = "# Notes\n\n## Decisions\n\n- First decision\n\n## Open Questions\n\n- Q1\n";
        let merged = append_markdown_section(initial, Some("Decisions"), "- Second decision");
        assert!(merged.contains("- First decision\n\n- Second decision\n\n## Open Questions"));

        let added = append_markdown_section(&merged, Some("Followups"), "- Check benchmarks");
        assert!(added.contains("## Followups\n\n- Check benchmarks"));
    }

    #[test]
    fn append_and_write_enforce_note_size_limit_before_persisting_and_keep_existing_note_readable()
    {
        let root = TempDir::new().expect("temp root");
        let notes_dir = ensure_notes_layout(root.path()).expect("notes layout");
        let locks = PathLockManager::new(root.path().join(".locks")).expect("locks");

        let near_limit_body = "a".repeat(MAX_NOTE_BYTES as usize - 512);
        let initial = write_note_to_disk(
            &notes_dir,
            &locks,
            &WriteNoteRequest {
                path: "shared/notes/near-limit.md".to_string(),
                title: "Near Limit".to_string(),
                tags: vec![],
                content: near_limit_body,
                project: None,
                expected_revision: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            },
            None,
        )
        .expect("initial near-limit write must succeed");
        let initial_revision = match initial {
            WriteNoteResult::Written { revision, .. } => revision,
            other => panic!("expected Written, got {other:?}"),
        };

        // Appending enough bytes to cross MAX_NOTE_BYTES must fail before persisting.
        let overflow_append = append_note_to_disk(
            &notes_dir,
            &locks,
            &AppendNoteRequest {
                path: "shared/notes/near-limit.md".to_string(),
                content: "b".repeat(2048),
                heading: None,
                project: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            },
            None,
        );
        assert!(
            matches!(overflow_append, Err(SecondBrainError::InvalidArguments(_))),
            "expected InvalidArguments on oversized append, got {overflow_append:?}"
        );

        // Existing note must remain untouched, readable, and have zero orphaned conflict backups.
        let intact = read_note_from_disk(&notes_dir, "shared/notes/near-limit.md", Some(32))
            .expect("existing note must stay readable after rejected append");
        assert_eq!(intact.revision, initial_revision);

        // Oversized overwrite without expected_revision must fail without creating a conflict backup.
        let overflow_write = write_note_to_disk(
            &notes_dir,
            &locks,
            &WriteNoteRequest {
                path: "shared/notes/near-limit.md".to_string(),
                title: "Too Large".to_string(),
                tags: vec![],
                content: "c".repeat(MAX_NOTE_BYTES as usize),
                project: None,
                expected_revision: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            },
            None,
        );
        assert!(matches!(
            overflow_write,
            Err(SecondBrainError::InvalidArguments(_))
        ));
        assert!(
            list_conflict_notes(&notes_dir)
                .expect("list conflicts")
                .is_empty(),
            "rejected oversized write must not leave behind a conflict backup"
        );

        // Subsequent valid append and shrink write still succeed cleanly.
        append_note_to_disk(
            &notes_dir,
            &locks,
            &AppendNoteRequest {
                path: "shared/notes/near-limit.md".to_string(),
                content: "small tail".to_string(),
                heading: None,
                project: None,
                updated_by: Some("tester".to_string()),
                active_project: None,
            },
            None,
        )
        .expect("small append within limit must still succeed");
    }
}
