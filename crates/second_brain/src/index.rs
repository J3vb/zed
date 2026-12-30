use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use sqlez::connection::Connection;
use sqlez::statement::Statement;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, UNIX_EPOCH};

use crate::SecondBrainError;
use crate::project::ProjectScope;
use crate::storage::{
    create_private_dir_all, parse_markdown_note, parse_relative_note_path, read_bounded_note_bytes,
    sha256_hex, title_fallback_from_path, validate_note_path,
};

const SCHEMA_VERSION: &str = "2";
const WATCH_DEBOUNCE: Duration = Duration::from_millis(50);
const MAX_FTS_QUERY_CHARS: usize = 1024;
const MAX_FTS_EXPRESSIONS: usize = 32;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SearchHit {
    pub path: String,
    pub project: Option<String>,
    pub folder: String,
    pub title: String,
    pub tags: Vec<String>,
    pub updated: Option<String>,
    pub snippet: String,
    pub score: f64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteSummary {
    pub path: String,
    pub project: Option<String>,
    pub folder: String,
    pub title: String,
    pub tags: Vec<String>,
    pub updated: Option<String>,
    pub updated_by: Option<String>,
    pub updated_on: Option<String>,
    pub revision: String,
    pub excerpt: String,
}

#[derive(Debug, Clone, Default)]
pub struct SearchNotesQuery {
    pub query: String,
    pub scope: Option<ProjectScope>,
    pub active_project: Option<String>,
    pub tag: Option<String>,
    pub folder: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default)]
pub struct ListNotesQuery {
    pub scope: Option<ProjectScope>,
    pub active_project: Option<String>,
    pub folder: Option<String>,
    pub tag: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndexStats {
    pub indexed_notes: usize,
    pub index_path: PathBuf,
    pub index_size_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchChange {
    Updated(Vec<String>),
    Removed(Vec<String>),
    Rescanned,
}

pub type ChangeCallback = Arc<dyn Fn(WatchChange) + Send + Sync>;

/// Computes a machine-local cache path for the SQLite FTS5 index outside the
/// notes directory so the index is never committed to Git and stays per-PC.
pub fn default_index_path(root_dir: &Path) -> PathBuf {
    let canonical = dunce::canonicalize(root_dir).unwrap_or_else(|_| root_dir.to_path_buf());
    let root_hash = sha256_hex(canonical.to_string_lossy().as_bytes());
    let base_cache = dirs::cache_dir()
        .or_else(dirs::data_local_dir)
        .or_else(|| dirs::home_dir().map(|home| home.join(".cache")))
        .unwrap_or_else(private_fallback_temp_dir);
    base_cache
        .join("zed-second-brain")
        .join(&root_hash[..16])
        .join("index.sqlite")
}

pub(crate) fn private_fallback_temp_dir() -> PathBuf {
    let user_tag = std::env::var("USER")
        .or_else(|_| std::env::var("USERNAME"))
        .unwrap_or_else(|_| "local".to_string());
    let sanitized: String = user_tag
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
        })
        .take(32)
        .collect();
    let suffix = if sanitized.is_empty() {
        "local"
    } else {
        sanitized.as_str()
    };
    std::env::temp_dir().join(format!("zed-private-{suffix}"))
}

/// SQLite FTS5 search index backed by Zed's bundled SQLite (`sqlez`).
/// Always rebuildable from the Markdown files in `notes/`.
pub struct NoteIndex {
    connection: Mutex<Connection>,
    index_path: PathBuf,
}

impl NoteIndex {
    /// Opens or creates the local FTS5 SQLite index. If the database is missing,
    /// outdated, or corrupted, it is automatically recreated and rebuilt from
    /// `notes_dir`.
    pub fn open_or_rebuild(
        index_path: PathBuf,
        notes_dir: &Path,
    ) -> Result<Self, SecondBrainError> {
        if let Some(parent) = index_path.parent() {
            create_private_dir_all(parent)?;
        }
        reject_symlink_sqlite_files(&index_path)?;

        match Self::try_open_existing(&index_path) {
            Ok((index, needs_full_rebuild)) => {
                tighten_sqlite_permissions(&index_path);
                if needs_full_rebuild {
                    index.rebuild_from_disk(notes_dir)?;
                } else {
                    index.sync_incremental(notes_dir)?;
                }
                tighten_sqlite_permissions(&index_path);
                Ok(index)
            }
            Err(error) => {
                log::warn!(
                    "Recreating second brain SQLite index at {} after open error: {error}",
                    index_path.display()
                );
                remove_sqlite_files(&index_path);
                let (index, _) = Self::try_open_existing(&index_path)?;
                index.rebuild_from_disk(notes_dir)?;
                tighten_sqlite_permissions(&index_path);
                Ok(index)
            }
        }
    }

    fn try_open_existing(index_path: &Path) -> Result<(Self, bool), SecondBrainError> {
        reject_symlink_sqlite_files(index_path)?;
        let uri = index_path.to_string_lossy().to_string();
        let connection = Connection::open_file(&uri);
        if !connection.persistent() {
            return Err(SecondBrainError::Index(format!(
                "Failed to open persistent SQLite index at {}",
                index_path.display()
            )));
        }

        configure_connection(&connection)?;
        let needs_rebuild = ensure_schema(&connection)?;
        Ok((
            Self {
                connection: Mutex::new(connection),
                index_path: index_path.to_path_buf(),
            },
            needs_rebuild,
        ))
    }

    pub fn index_path(&self) -> &Path {
        &self.index_path
    }

    pub fn rebuild_from_disk(&self, notes_dir: &Path) -> Result<IndexStats, SecondBrainError> {
        let records = collect_all_note_records(notes_dir)?;
        let connection = self.connection.lock();

        connection
            .with_savepoint("second_brain_rebuild", || {
                connection.exec("DELETE FROM notes_fts;")?()?;
                connection.exec("DELETE FROM notes_meta;")?()?;

                for record in &records {
                    insert_note_record(&connection, record)?;
                }

                connection.exec_bound(
                    "INSERT OR REPLACE INTO index_meta (key, value) VALUES ('schema_version', ?);",
                )?(SCHEMA_VERSION)?;
                Ok(())
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        if let Err(error) = connection
            .exec("PRAGMA wal_checkpoint(TRUNCATE);")
            .and_then(|mut exec| exec())
        {
            log::debug!("SQLite WAL checkpoint skipped after rebuild: {error}");
        }

        drop(connection);
        self.stats()
    }

    pub fn sync_incremental(&self, notes_dir: &Path) -> Result<IndexStats, SecondBrainError> {
        let disk_files = discover_markdown_files(notes_dir)?;
        let connection = self.connection.lock();

        let existing_rows = {
            let mut statement = Statement::prepare(
                &connection,
                "SELECT path, mtime_nanos, size_bytes FROM notes_meta;",
            )
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;
            statement
                .map(|row| {
                    Ok((
                        row.column_text(0)?.to_string(),
                        row.column_int64(1)?,
                        row.column_int64(2)?,
                    ))
                })
                .map_err(|error| SecondBrainError::Index(error.to_string()))?
        };

        let existing_map: HashMap<String, (i64, i64)> = existing_rows
            .into_iter()
            .map(|(path, mtime, size)| (path, (mtime, size)))
            .collect();

        let mut disk_paths: HashSet<String> = HashSet::with_capacity(disk_files.len());
        let mut to_upsert: Vec<IndexedNoteRecord> = Vec::new();

        for (relative_path, absolute_path, mtime_nanos, size_bytes) in disk_files {
            disk_paths.insert(relative_path.clone());
            let unchanged =
                existing_map
                    .get(&relative_path)
                    .is_some_and(|&(stored_mtime, stored_size)| {
                        stored_mtime == mtime_nanos && stored_size == size_bytes
                    });
            if unchanged {
                continue;
            }
            if let Some(record) =
                build_note_record(&relative_path, &absolute_path, mtime_nanos, size_bytes)
            {
                to_upsert.push(record);
            }
        }

        let to_delete: Vec<String> = existing_map
            .keys()
            .filter(|path| !disk_paths.contains(*path))
            .cloned()
            .collect();

        if !to_upsert.is_empty() || !to_delete.is_empty() {
            connection
                .with_savepoint("second_brain_sync", || {
                    for path in &to_delete {
                        delete_note_by_path(&connection, path)?;
                    }
                    for record in &to_upsert {
                        upsert_note_record(&connection, record)?;
                    }
                    Ok(())
                })
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        }

        drop(connection);
        self.stats()
    }

    pub fn upsert_note_from_disk(
        &self,
        notes_dir: &Path,
        relative_path: &str,
    ) -> Result<bool, SecondBrainError> {
        let validated = match validate_note_path(notes_dir, relative_path) {
            Ok(validated) => validated,
            Err(_) => return Ok(false),
        };
        if !validated.absolute_path.is_file() {
            return self.remove_note(&validated.relative_path);
        }

        let metadata = match fs::metadata(&validated.absolute_path) {
            Ok(metadata) => metadata,
            Err(_) => return self.remove_note(&validated.relative_path),
        };
        let (mtime_nanos, size_bytes) = file_metadata_stamp(&metadata);
        let Some(record) = build_note_record(
            &validated.relative_path,
            &validated.absolute_path,
            mtime_nanos,
            size_bytes,
        ) else {
            return Ok(false);
        };

        let connection = self.connection.lock();
        connection
            .with_savepoint("second_brain_upsert", || {
                upsert_note_record(&connection, &record)
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        Ok(true)
    }

    pub fn remove_note(&self, relative_path: &str) -> Result<bool, SecondBrainError> {
        let normalized = relative_path.replace('\\', "/");
        let connection = self.connection.lock();
        let mut removed = false;
        connection
            .with_savepoint("second_brain_remove", || {
                removed = delete_note_by_path(&connection, &normalized)?;
                Ok(())
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        Ok(removed)
    }

    pub fn search(&self, query: &SearchNotesQuery) -> Result<Vec<SearchHit>, SecondBrainError> {
        let limit = query.limit.unwrap_or(20).clamp(1, 200) as i64;
        let fts_expression = build_fts5_query(&query.query);
        let scope = query.scope.clone().unwrap_or(ProjectScope::Current);
        let normalized_folder = query
            .folder
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let normalized_tag = query
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);

        let connection = self.connection.lock();

        if let Some(match_query) = fts_expression {
            let mut sql = String::from(
                "SELECT m.path, m.project, m.folder, m.title, m.tags_json, m.updated, \
                 snippet(notes_fts, 2, '[', ']', '...', 24), \
                 bm25(notes_fts, 4.0, 3.0, 1.0) AS rank_score \
                 FROM notes_fts \
                 JOIN notes_meta AS m ON m.id = notes_fts.rowid \
                 WHERE notes_fts MATCH ?",
            );
            let mut text_params: Vec<String> = vec![match_query];

            append_scope_filter(
                &mut sql,
                &mut text_params,
                &scope,
                query.active_project.as_deref(),
            );
            if let Some(folder) = normalized_folder {
                sql.push_str(" AND m.folder = ?");
                text_params.push(folder);
            }
            if let Some(tag) = normalized_tag {
                sql.push_str(" AND m.tags_text LIKE ? ESCAPE '\\'");
                text_params.push(format!("% {} %", escape_like_pattern(&tag)));
            }

            let boost_project = match (&scope, query.active_project.as_deref()) {
                (ProjectScope::Current, Some(slug)) => slug.to_string(),
                _ => String::new(),
            };
            sql.push_str(
                " ORDER BY (rank_score - CASE WHEN ? != '' AND m.project = ? THEN 1.5 ELSE 0.0 END) ASC, \
                 m.updated DESC, m.path ASC LIMIT ?",
            );
            text_params.push(boost_project.clone());
            text_params.push(boost_project);

            let mut statement = Statement::prepare(&connection, &sql)
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;
            for (index, param) in text_params.iter().enumerate() {
                statement
                    .bind_text((index + 1) as i32, param)
                    .map_err(|error| SecondBrainError::Index(error.to_string()))?;
            }
            statement
                .bind_int64((text_params.len() + 1) as i32, limit)
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;

            let rows = statement
                .map(|row| {
                    let path = row.column_text(0)?.to_string();
                    let project_raw = row.column_text(1)?.to_string();
                    let folder = row.column_text(2)?.to_string();
                    let title = row.column_text(3)?.to_string();
                    let tags_json = row.column_text(4)?;
                    let tags: Vec<String> = serde_json::from_str(tags_json).unwrap_or_default();
                    let updated_raw = row.column_text(5)?.to_string();
                    let snippet = row.column_text(6)?.to_string();
                    let raw_rank = row.column_double(7)?;

                    Ok(SearchHit {
                        path,
                        project: if project_raw.is_empty() {
                            None
                        } else {
                            Some(project_raw)
                        },
                        folder,
                        title,
                        tags,
                        updated: if updated_raw.is_empty() {
                            None
                        } else {
                            Some(updated_raw)
                        },
                        snippet,
                        // Convert SQLite's negative BM25 score into a positive relevance score.
                        score: -raw_rank,
                    })
                })
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;

            return Ok(rows);
        }

        // Empty or punctuation-only query: fall back to filtered listing ordered by recency.
        if !query.query.trim().is_empty() {
            return Ok(Vec::new());
        }

        let mut sql = String::from(
            "SELECT m.path, m.project, m.folder, m.title, m.tags_json, m.updated, m.excerpt \
             FROM notes_meta AS m WHERE 1 = 1",
        );
        let mut text_params: Vec<String> = Vec::new();
        append_scope_filter(
            &mut sql,
            &mut text_params,
            &scope,
            query.active_project.as_deref(),
        );
        if let Some(folder) = normalized_folder {
            sql.push_str(" AND m.folder = ?");
            text_params.push(folder);
        }
        if let Some(tag) = normalized_tag {
            sql.push_str(" AND m.tags_text LIKE ? ESCAPE '\\'");
            text_params.push(format!("% {} %", escape_like_pattern(&tag)));
        }

        let boost_project = match (&scope, query.active_project.as_deref()) {
            (ProjectScope::Current, Some(slug)) => slug.to_string(),
            _ => String::new(),
        };
        sql.push_str(
            " ORDER BY CASE WHEN ? != '' AND m.project = ? THEN 0 ELSE 1 END ASC, \
             m.updated DESC, m.path ASC LIMIT ?",
        );
        text_params.push(boost_project.clone());
        text_params.push(boost_project);

        let mut statement = Statement::prepare(&connection, &sql)
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        for (index, param) in text_params.iter().enumerate() {
            statement
                .bind_text((index + 1) as i32, param)
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        }
        statement
            .bind_int64((text_params.len() + 1) as i32, limit)
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        let rows = statement
            .map(|row| {
                let path = row.column_text(0)?.to_string();
                let project_raw = row.column_text(1)?.to_string();
                let folder = row.column_text(2)?.to_string();
                let title = row.column_text(3)?.to_string();
                let tags_json = row.column_text(4)?;
                let tags: Vec<String> = serde_json::from_str(tags_json).unwrap_or_default();
                let updated_raw = row.column_text(5)?.to_string();
                let excerpt = row.column_text(6)?.to_string();

                Ok(SearchHit {
                    path,
                    project: if project_raw.is_empty() {
                        None
                    } else {
                        Some(project_raw)
                    },
                    folder,
                    title,
                    tags,
                    updated: if updated_raw.is_empty() {
                        None
                    } else {
                        Some(updated_raw)
                    },
                    snippet: excerpt,
                    score: 0.0,
                })
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        Ok(rows)
    }

    pub fn list_notes(&self, query: &ListNotesQuery) -> Result<Vec<NoteSummary>, SecondBrainError> {
        let limit = query.limit.unwrap_or(50).clamp(1, 500) as i64;
        let scope = query.scope.clone().unwrap_or(ProjectScope::Current);
        let normalized_folder = query
            .folder
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string);
        let normalized_tag = query
            .tag
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_ascii_lowercase);

        let mut sql = String::from(
            "SELECT m.path, m.project, m.folder, m.title, m.tags_json, m.updated, \
             m.updated_by, m.revision, m.excerpt, m.updated_on \
             FROM notes_meta AS m WHERE 1 = 1",
        );
        let mut text_params: Vec<String> = Vec::new();
        append_scope_filter(
            &mut sql,
            &mut text_params,
            &scope,
            query.active_project.as_deref(),
        );
        if let Some(folder) = normalized_folder {
            sql.push_str(" AND m.folder = ?");
            text_params.push(folder);
        }
        if let Some(tag) = normalized_tag {
            sql.push_str(" AND m.tags_text LIKE ? ESCAPE '\\'");
            text_params.push(format!("% {} %", escape_like_pattern(&tag)));
        }

        let boost_project = match (&scope, query.active_project.as_deref()) {
            (ProjectScope::Current, Some(slug)) => slug.to_string(),
            _ => String::new(),
        };
        sql.push_str(
            " ORDER BY CASE WHEN ? != '' AND m.project = ? THEN 0 ELSE 1 END ASC, \
             m.updated DESC, m.path ASC LIMIT ?",
        );
        text_params.push(boost_project.clone());
        text_params.push(boost_project);

        let connection = self.connection.lock();
        let mut statement = Statement::prepare(&connection, &sql)
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        for (index, param) in text_params.iter().enumerate() {
            statement
                .bind_text((index + 1) as i32, param)
                .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        }
        statement
            .bind_int64((text_params.len() + 1) as i32, limit)
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        let rows = statement
            .map(|row| {
                let path = row.column_text(0)?.to_string();
                let project_raw = row.column_text(1)?.to_string();
                let folder = row.column_text(2)?.to_string();
                let title = row.column_text(3)?.to_string();
                let tags_json = row.column_text(4)?;
                let tags: Vec<String> = serde_json::from_str(tags_json).unwrap_or_default();
                let updated_raw = row.column_text(5)?.to_string();
                let updated_by_raw = row.column_text(6)?.to_string();
                let revision = row.column_text(7)?.to_string();
                let excerpt = row.column_text(8)?.to_string();
                let updated_on = row.column_text(9)?.to_string();

                Ok(NoteSummary {
                    path,
                    project: if project_raw.is_empty() {
                        None
                    } else {
                        Some(project_raw)
                    },
                    folder,
                    title,
                    tags,
                    updated: if updated_raw.is_empty() {
                        None
                    } else {
                        Some(updated_raw)
                    },
                    updated_by: if updated_by_raw.is_empty() {
                        None
                    } else {
                        Some(updated_by_raw)
                    },
                    updated_on: Some(updated_on).filter(|value| !value.is_empty()),
                    revision,
                    excerpt,
                })
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        Ok(rows)
    }

    pub fn project_note_counts(&self) -> Result<HashMap<String, usize>, SecondBrainError> {
        let connection = self.connection.lock();
        let mut statement = Statement::prepare(
            &connection,
            "SELECT project, COUNT(*) FROM notes_meta WHERE project != '' GROUP BY project;",
        )
        .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        let rows = statement
            .map(|row| {
                Ok((
                    row.column_text(0)?.to_string(),
                    row.column_int64(1)? as usize,
                ))
            })
            .map_err(|error| SecondBrainError::Index(error.to_string()))?;

        Ok(rows.into_iter().collect())
    }

    pub fn stats(&self) -> Result<IndexStats, SecondBrainError> {
        let connection = self.connection.lock();
        let count: i64 = connection
            .select_row::<i64>("SELECT COUNT(*) FROM notes_meta;")
            .map_err(|error| SecondBrainError::Index(error.to_string()))?(
        )
        .map_err(|error| SecondBrainError::Index(error.to_string()))?
        .unwrap_or(0);
        drop(connection);

        let index_size_bytes = sqlite_total_size_bytes(&self.index_path);

        Ok(IndexStats {
            indexed_notes: count.max(0) as usize,
            index_path: self.index_path.clone(),
            index_size_bytes,
        })
    }
}

/// Watches `<root>/notes/` and automatically updates the SQLite FTS5 index
/// whenever Markdown files are created, modified, renamed, or deleted.
pub struct NoteWatcher {
    stop_flag: Arc<AtomicBool>,
    _watcher: RecommendedWatcher,
    worker_thread: Option<JoinHandle<()>>,
}

impl NoteWatcher {
    pub fn start(
        notes_dir: PathBuf,
        index: Arc<NoteIndex>,
        on_change: Option<ChangeCallback>,
    ) -> Result<Self, SecondBrainError> {
        let canonical_notes =
            dunce::canonicalize(&notes_dir).map_err(|error| SecondBrainError::Io {
                path: notes_dir,
                source: error,
            })?;

        let (event_sender, event_receiver) = mpsc::channel::<notify::Result<Event>>();
        let mut watcher = notify::recommended_watcher(move |event| {
            if let Err(error) = event_sender.send(event) {
                log::debug!("Second brain watcher receiver closed: {error}");
            }
        })
        .map_err(|error| SecondBrainError::Watch(error.to_string()))?;

        watcher
            .watch(&canonical_notes, RecursiveMode::Recursive)
            .map_err(|error| SecondBrainError::Watch(error.to_string()))?;

        let stop_flag = Arc::new(AtomicBool::new(false));
        let worker_stop = stop_flag.clone();
        let worker_notes_dir = canonical_notes;

        let worker_thread = thread::Builder::new()
            .name("second-brain-watcher".to_string())
            .spawn(move || {
                let mut pending_paths: HashSet<PathBuf> = HashSet::new();
                let mut needs_rescan = false;

                while !worker_stop.load(Ordering::Relaxed) {
                    match event_receiver.recv_timeout(WATCH_DEBOUNCE) {
                        Ok(Ok(event)) => {
                            collect_watch_event(&event, &mut pending_paths, &mut needs_rescan);
                        }
                        Ok(Err(error)) => {
                            log::warn!("Second brain file watcher reported error: {error}");
                            needs_rescan = true;
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            if needs_rescan || !pending_paths.is_empty() {
                                apply_watch_batch(
                                    &worker_notes_dir,
                                    &index,
                                    &mut pending_paths,
                                    &mut needs_rescan,
                                    on_change.as_ref(),
                                );
                            }
                        }
                        Err(RecvTimeoutError::Disconnected) => {
                            break;
                        }
                    }
                }
            })
            .map_err(|error| SecondBrainError::Watch(error.to_string()))?;

        Ok(Self {
            stop_flag,
            _watcher: watcher,
            worker_thread: Some(worker_thread),
        })
    }
}

impl Drop for NoteWatcher {
    fn drop(&mut self) {
        self.stop_flag.store(true, Ordering::Relaxed);
        if let Some(handle) = self.worker_thread.take() {
            if let Err(error) = handle.join() {
                log::warn!("Second brain watcher thread panicked on shutdown: {error:?}");
            }
        }
    }
}

fn collect_watch_event(
    event: &Event,
    pending_paths: &mut HashSet<PathBuf>,
    needs_rescan: &mut bool,
) {
    if event.need_rescan() {
        *needs_rescan = true;
        return;
    }

    match event.kind {
        EventKind::Access(_) => return,
        EventKind::Create(_)
        | EventKind::Modify(_)
        | EventKind::Remove(_)
        | EventKind::Any
        | EventKind::Other => {}
    }

    if event.paths.is_empty() {
        *needs_rescan = true;
        return;
    }

    for path in &event.paths {
        if let Some(file_name) = path.file_name().and_then(|name| name.to_str()) {
            if file_name.starts_with(".sb-tmp-") || file_name.starts_with('.') {
                continue;
            }
        }
        // Directory renames/deletes affect nested notes; trigger an incremental rescan.
        if path.extension().is_none() {
            *needs_rescan = true;
        } else if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            pending_paths.insert(path.clone());
        }
    }
}

fn apply_watch_batch(
    notes_dir: &Path,
    index: &NoteIndex,
    pending_paths: &mut HashSet<PathBuf>,
    needs_rescan: &mut bool,
    on_change: Option<&ChangeCallback>,
) {
    if *needs_rescan {
        *needs_rescan = false;
        pending_paths.clear();
        if let Err(error) = index.sync_incremental(notes_dir) {
            log::warn!("Failed to rescan second brain index after filesystem event: {error}");
        } else if let Some(callback) = on_change {
            callback(WatchChange::Rescanned);
        }
        return;
    }

    let mut updated = Vec::new();
    let mut removed = Vec::new();

    for path in pending_paths.drain() {
        let relative = match path.strip_prefix(notes_dir) {
            Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
            Err(_) => {
                // On Windows, notify may emit paths with a `\\?\` verbatim prefix.
                // Try lexical simplification first so deleted files (where canonicalize
                // returns NotFound) are still removed from the index.
                let simplified = dunce::simplified(&path);
                if let Ok(relative) = simplified.strip_prefix(notes_dir) {
                    relative.to_string_lossy().replace('\\', "/")
                } else {
                    let canonical = dunce::canonicalize(&path).unwrap_or(path);
                    match canonical.strip_prefix(notes_dir) {
                        Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
                        Err(_) => continue,
                    }
                }
            }
        };

        let exists = notes_dir.join(&relative).is_file();
        if exists {
            match index.upsert_note_from_disk(notes_dir, &relative) {
                Ok(true) => updated.push(relative),
                Ok(false) => {}
                Err(error) => {
                    log::warn!("Failed to update index for {relative}: {error}");
                }
            }
        } else {
            match index.remove_note(&relative) {
                Ok(true) => removed.push(relative),
                Ok(false) => {}
                Err(error) => {
                    log::warn!("Failed to remove {relative} from index: {error}");
                }
            }
        }
    }

    if let Some(callback) = on_change {
        if !updated.is_empty() {
            callback(WatchChange::Updated(updated));
        }
        if !removed.is_empty() {
            callback(WatchChange::Removed(removed));
        }
    }
}

struct IndexedNoteRecord {
    path: String,
    project: String,
    folder: String,
    title: String,
    tags_json: String,
    tags_text: String,
    tags_fts: String,
    updated: String,
    updated_by: String,
    updated_on: String,
    revision: String,
    mtime_nanos: i64,
    size_bytes: i64,
    excerpt: String,
    body: String,
}

fn configure_connection(connection: &Connection) -> Result<(), SecondBrainError> {
    let pragmas = [
        "PRAGMA journal_mode = WAL;",
        "PRAGMA synchronous = NORMAL;",
        "PRAGMA temp_store = MEMORY;",
        "PRAGMA cache_size = -2000;",
    ];
    for pragma in pragmas {
        connection
            .exec(pragma)
            .map_err(|error| SecondBrainError::Index(error.to_string()))?()
        .map_err(|error| SecondBrainError::Index(error.to_string()))?;
    }
    Ok(())
}

fn ensure_schema(connection: &Connection) -> Result<bool, SecondBrainError> {
    connection
        .exec(
            "CREATE TABLE IF NOT EXISTS index_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
        )
        .map_err(|error| SecondBrainError::Index(error.to_string()))?()
    .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    let existing_version: Option<String> = connection
        .select_row::<String>("SELECT value FROM index_meta WHERE key = 'schema_version';")
        .map_err(|error| SecondBrainError::Index(error.to_string()))?(
    )
    .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    let version_matches = existing_version.as_deref() == Some(SCHEMA_VERSION);
    if !version_matches {
        connection
            .exec("DROP TABLE IF EXISTS notes_fts;")
            .map_err(|error| SecondBrainError::Index(error.to_string()))?()
        .map_err(|error| SecondBrainError::Index(error.to_string()))?;
        connection
            .exec("DROP TABLE IF EXISTS notes_meta;")
            .map_err(|error| SecondBrainError::Index(error.to_string()))?()
        .map_err(|error| SecondBrainError::Index(error.to_string()))?;
    }

    connection
        .exec(
            "CREATE TABLE IF NOT EXISTS notes_meta (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                path TEXT NOT NULL UNIQUE,
                project TEXT NOT NULL,
                folder TEXT NOT NULL,
                title TEXT NOT NULL,
                tags_json TEXT NOT NULL,
                tags_text TEXT NOT NULL,
                updated TEXT NOT NULL,
                updated_by TEXT NOT NULL,
                updated_on TEXT NOT NULL,
                revision TEXT NOT NULL,
                mtime_nanos INTEGER NOT NULL,
                size_bytes INTEGER NOT NULL,
                excerpt TEXT NOT NULL
            );",
        )
        .map_err(|error| SecondBrainError::Index(error.to_string()))?()
    .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    connection
        .exec("CREATE INDEX IF NOT EXISTS idx_notes_meta_project_folder ON notes_meta(project, folder);")
        .map_err(|error| SecondBrainError::Index(error.to_string()))?()
        .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    connection
        .exec("CREATE INDEX IF NOT EXISTS idx_notes_meta_updated ON notes_meta(updated DESC);")
        .map_err(|error| SecondBrainError::Index(error.to_string()))?()
    .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    connection
        .exec(
            "CREATE VIRTUAL TABLE IF NOT EXISTS notes_fts USING fts5(
                title,
                tags,
                body,
                tokenize = 'unicode61 remove_diacritics 2'
            );",
        )
        .map_err(|error| SecondBrainError::Index(error.to_string()))?()
    .map_err(|error| SecondBrainError::Index(error.to_string()))?;

    Ok(!version_matches)
}

fn insert_note_record(connection: &Connection, record: &IndexedNoteRecord) -> anyhow::Result<()> {
    let mut insert_meta = Statement::prepare(
        connection,
        "INSERT INTO notes_meta \
         (path, project, folder, title, tags_json, tags_text, updated, updated_by, revision, mtime_nanos, size_bytes, excerpt, updated_on) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?);",
    )?;
    insert_meta.bind_text(1, &record.path)?;
    insert_meta.bind_text(2, &record.project)?;
    insert_meta.bind_text(3, &record.folder)?;
    insert_meta.bind_text(4, &record.title)?;
    insert_meta.bind_text(5, &record.tags_json)?;
    insert_meta.bind_text(6, &record.tags_text)?;
    insert_meta.bind_text(7, &record.updated)?;
    insert_meta.bind_text(8, &record.updated_by)?;
    insert_meta.bind_text(9, &record.revision)?;
    insert_meta.bind_int64(10, record.mtime_nanos)?;
    insert_meta.bind_int64(11, record.size_bytes)?;
    insert_meta.bind_text(12, &record.excerpt)?;
    insert_meta.bind_text(13, &record.updated_on)?;
    insert_meta.exec()?;

    let row_id: i64 = connection.select_row::<i64>("SELECT last_insert_rowid();")?()?
        .ok_or_else(|| anyhow::anyhow!("Missing last_insert_rowid after insert"))?;

    let mut insert_fts = Statement::prepare(
        connection,
        "INSERT INTO notes_fts (rowid, title, tags, body) VALUES (?, ?, ?, ?);",
    )?;
    insert_fts.bind_int64(1, row_id)?;
    insert_fts.bind_text(2, &record.title)?;
    insert_fts.bind_text(3, &record.tags_fts)?;
    insert_fts.bind_text(4, &record.body)?;
    insert_fts.exec()?;

    Ok(())
}

fn upsert_note_record(connection: &Connection, record: &IndexedNoteRecord) -> anyhow::Result<()> {
    let existing_id: Option<i64> = connection
        .select_row_bound::<&str, i64>("SELECT id FROM notes_meta WHERE path = ?;")?(
        record.path.as_str(),
    )?;

    if let Some(row_id) = existing_id {
        let mut delete_fts =
            Statement::prepare(connection, "DELETE FROM notes_fts WHERE rowid = ?;")?;
        delete_fts.bind_int64(1, row_id)?;
        delete_fts.exec()?;

        let mut update_meta = Statement::prepare(
            connection,
            "UPDATE notes_meta SET \
             project = ?, folder = ?, title = ?, tags_json = ?, tags_text = ?, \
             updated = ?, updated_by = ?, revision = ?, mtime_nanos = ?, size_bytes = ?, excerpt = ?, \
             updated_on = ? \
             WHERE id = ?;",
        )?;
        update_meta.bind_text(1, &record.project)?;
        update_meta.bind_text(2, &record.folder)?;
        update_meta.bind_text(3, &record.title)?;
        update_meta.bind_text(4, &record.tags_json)?;
        update_meta.bind_text(5, &record.tags_text)?;
        update_meta.bind_text(6, &record.updated)?;
        update_meta.bind_text(7, &record.updated_by)?;
        update_meta.bind_text(8, &record.revision)?;
        update_meta.bind_int64(9, record.mtime_nanos)?;
        update_meta.bind_int64(10, record.size_bytes)?;
        update_meta.bind_text(11, &record.excerpt)?;
        update_meta.bind_text(12, &record.updated_on)?;
        update_meta.bind_int64(13, row_id)?;
        update_meta.exec()?;

        let mut insert_fts = Statement::prepare(
            connection,
            "INSERT INTO notes_fts (rowid, title, tags, body) VALUES (?, ?, ?, ?);",
        )?;
        insert_fts.bind_int64(1, row_id)?;
        insert_fts.bind_text(2, &record.title)?;
        insert_fts.bind_text(3, &record.tags_fts)?;
        insert_fts.bind_text(4, &record.body)?;
        insert_fts.exec()?;
    } else {
        insert_note_record(connection, record)?;
    }

    Ok(())
}

fn delete_note_by_path(connection: &Connection, path: &str) -> anyhow::Result<bool> {
    let existing_id: Option<i64> = connection
        .select_row_bound::<&str, i64>("SELECT id FROM notes_meta WHERE path = ?;")?(
        path
    )?;
    let Some(row_id) = existing_id else {
        return Ok(false);
    };

    let mut delete_fts = Statement::prepare(connection, "DELETE FROM notes_fts WHERE rowid = ?;")?;
    delete_fts.bind_int64(1, row_id)?;
    delete_fts.exec()?;

    let mut delete_meta = Statement::prepare(connection, "DELETE FROM notes_meta WHERE id = ?;")?;
    delete_meta.bind_int64(1, row_id)?;
    delete_meta.exec()?;

    Ok(true)
}

fn append_scope_filter(
    sql: &mut String,
    params: &mut Vec<String>,
    scope: &ProjectScope,
    active_project: Option<&str>,
) {
    match scope {
        ProjectScope::All => {}
        ProjectScope::Shared => {
            sql.push_str(" AND m.project = ''");
        }
        ProjectScope::Project(slug) => {
            sql.push_str(" AND m.project = ?");
            params.push(slug.clone());
        }
        ProjectScope::Current => {
            if let Some(slug) = active_project {
                sql.push_str(" AND (m.project = '' OR m.project = ?)");
                params.push(slug.to_string());
            }
            // When no active project can be resolved, fallback searches shared + all projects.
        }
    }
}

fn collect_all_note_records(notes_dir: &Path) -> Result<Vec<IndexedNoteRecord>, SecondBrainError> {
    let discovered = discover_markdown_files(notes_dir)?;
    let mut records = Vec::with_capacity(discovered.len());
    for (relative_path, absolute_path, mtime_nanos, size_bytes) in discovered {
        if let Some(record) =
            build_note_record(&relative_path, &absolute_path, mtime_nanos, size_bytes)
        {
            records.push(record);
        }
    }
    Ok(records)
}

fn discover_markdown_files(
    notes_dir: &Path,
) -> Result<Vec<(String, PathBuf, i64, i64)>, SecondBrainError> {
    let canonical_notes = dunce::canonicalize(notes_dir).map_err(|error| SecondBrainError::Io {
        path: notes_dir.to_path_buf(),
        source: error,
    })?;

    let mut files = Vec::new();
    // WalkDir with follow_links(false) never traverses symlinks out of canonical_notes.
    for entry in walkdir::WalkDir::new(&canonical_notes)
        .follow_links(false)
        .into_iter()
    {
        let entry = match entry {
            Ok(entry) => entry,
            Err(error) => {
                log::warn!("Skipping unreadable entry in notes directory: {error}");
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let Some(file_name) = entry.file_name().to_str() else {
            continue;
        };
        if file_name.starts_with('.') || !file_name.to_ascii_lowercase().ends_with(".md") {
            continue;
        }
        let Ok(relative) = entry.path().strip_prefix(&canonical_notes) else {
            continue;
        };
        let relative_str = relative.to_string_lossy().replace('\\', "/");
        if parse_relative_note_path(&relative_str).is_err() {
            continue;
        }
        let Ok(metadata) = entry.metadata() else {
            continue;
        };
        let (mtime_nanos, size_bytes) = file_metadata_stamp(&metadata);
        files.push((relative_str, entry.into_path(), mtime_nanos, size_bytes));
    }

    Ok(files)
}

fn build_note_record(
    relative_path: &str,
    absolute_path: &Path,
    mtime_nanos: i64,
    size_bytes: i64,
) -> Option<IndexedNoteRecord> {
    let parsed_path = parse_relative_note_path(relative_path).ok()?;
    let bytes = match read_bounded_note_bytes(absolute_path) {
        Ok(bytes) => bytes,
        Err(error) => {
            log::warn!("Skipping unreadable or oversized note {relative_path}: {error}");
            return None;
        }
    };
    let fallback_title = title_fallback_from_path(&parsed_path.relative_path);
    let parsed = match parse_markdown_note(&bytes, &fallback_title, parsed_path.project.as_deref())
    {
        Ok(parsed) => parsed,
        Err(error) => {
            log::warn!("Skipping note with unparseable content {relative_path}: {error}");
            return None;
        }
    };

    let tags_lower: Vec<String> = parsed
        .frontmatter
        .tags
        .iter()
        .map(|tag| tag.trim().to_ascii_lowercase())
        .filter(|tag| !tag.is_empty())
        .collect();
    let tags_json = serde_json::to_string(&tags_lower).unwrap_or_else(|_| "[]".to_string());
    let tags_fts = tags_lower.join(" ");
    let tags_text = if tags_lower.is_empty() {
        String::new()
    } else {
        format!(" {} ", tags_fts)
    };
    let excerpt = build_excerpt(&parsed.body, 180);

    Some(IndexedNoteRecord {
        path: parsed_path.relative_path,
        project: parsed_path.project.unwrap_or_default(),
        folder: parsed_path.folder,
        title: parsed.title,
        tags_json,
        tags_text,
        tags_fts,
        updated: parsed.frontmatter.updated.unwrap_or_default(),
        updated_by: parsed.frontmatter.updated_by.unwrap_or_default(),
        updated_on: parsed.frontmatter.updated_on.unwrap_or_default(),
        revision: parsed.revision,
        mtime_nanos,
        size_bytes,
        excerpt,
        body: parsed.body,
    })
}

fn build_excerpt(body: &str, max_chars: usize) -> String {
    let collapsed: String = body.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let excerpt: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{excerpt}...")
    } else {
        excerpt
    }
}

fn file_metadata_stamp(metadata: &fs::Metadata) -> (i64, i64) {
    let mtime_nanos = metadata
        .modified()
        .ok()
        .and_then(|modified| modified.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos().min(i64::MAX as u128) as i64)
        .unwrap_or(0);
    let size_bytes = metadata.len().min(i64::MAX as u64) as i64;
    (mtime_nanos, size_bytes)
}

fn sqlite_total_size_bytes(index_path: &Path) -> u64 {
    let base = index_path.to_string_lossy();
    ["", "-wal", "-shm"]
        .iter()
        .filter_map(|suffix| fs::metadata(format!("{base}{suffix}")).ok())
        .map(|metadata| metadata.len())
        .sum()
}

fn reject_symlink_sqlite_files(index_path: &Path) -> Result<(), SecondBrainError> {
    let base = index_path.to_string_lossy();
    for suffix in ["", "-wal", "-shm"] {
        let candidate = PathBuf::from(format!("{base}{suffix}"));
        if let Ok(metadata) = fs::symlink_metadata(&candidate)
            && metadata.file_type().is_symlink()
        {
            return Err(SecondBrainError::InvalidConfig(format!(
                "Refusing to open symlinked SQLite index file: {}",
                candidate.display()
            )));
        }
    }
    Ok(())
}

#[cfg_attr(not(unix), allow(unused_variables))]
fn tighten_sqlite_permissions(index_path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let base = index_path.to_string_lossy();
        for suffix in ["", "-wal", "-shm"] {
            let candidate = PathBuf::from(format!("{base}{suffix}"));
            if let Ok(metadata) = fs::symlink_metadata(&candidate)
                && metadata.file_type().is_file()
                && let Err(error) =
                    fs::set_permissions(&candidate, fs::Permissions::from_mode(0o600))
            {
                log::warn!(
                    "Failed to set private permissions on SQLite file {}: {error}",
                    candidate.display()
                );
            }
        }
    }
}

fn escape_like_pattern(raw: &str) -> String {
    let mut escaped = String::with_capacity(raw.len());
    for character in raw.chars() {
        if matches!(character, '\\' | '%' | '_') {
            escaped.push('\\');
        }
        escaped.push(character);
    }
    escaped
}

fn remove_sqlite_files(index_path: &Path) {
    let base = index_path.to_string_lossy();
    for suffix in ["", "-wal", "-shm"] {
        let candidate = PathBuf::from(format!("{base}{suffix}"));
        if fs::symlink_metadata(&candidate).is_ok()
            && let Err(error) = fs::remove_file(&candidate)
        {
            log::warn!(
                "Failed to remove stale index file {}: {error}",
                candidate.display()
            );
        }
    }
}

/// Converts arbitrary user/agent search input into a safe FTS5 MATCH expression
/// that never raises syntax errors on punctuation, unbalanced quotes, or FTS5
/// boolean keywords.
pub fn build_fts5_query(raw_query: &str) -> Option<String> {
    let bounded_input: String = raw_query.chars().take(MAX_FTS_QUERY_CHARS).collect();
    let mut expressions: Vec<String> = Vec::new();
    let mut chars = bounded_input.chars().peekable();

    while let Some(&character) = chars.peek() {
        if expressions.len() >= MAX_FTS_EXPRESSIONS {
            break;
        }
        if character.is_whitespace() {
            chars.next();
            continue;
        }
        if character == '"' {
            chars.next();
            let mut phrase = String::new();
            for next_char in chars.by_ref() {
                if next_char == '"' {
                    break;
                }
                phrase.push(next_char);
            }
            let phrase_tokens: Vec<String> = split_indexable_tokens(&phrase)
                .into_iter()
                .take(MAX_FTS_EXPRESSIONS)
                .collect();
            if !phrase_tokens.is_empty() {
                let escaped = phrase_tokens.join(" ").replace('"', "\"\"");
                expressions.push(format!("\"{escaped}\""));
            }
        } else {
            let mut chunk = String::new();
            while let Some(&next_char) = chars.peek() {
                if next_char.is_whitespace() || next_char == '"' {
                    break;
                }
                chunk.push(next_char);
                chars.next();
            }
            for token in split_indexable_tokens(&chunk) {
                if expressions.len() >= MAX_FTS_EXPRESSIONS {
                    break;
                }
                let escaped = token.replace('"', "\"\"");
                if token.chars().count() >= 2 {
                    expressions.push(format!("\"{escaped}\"*"));
                } else {
                    expressions.push(format!("\"{escaped}\""));
                }
            }
        }
    }

    if expressions.is_empty() {
        None
    } else {
        Some(expressions.join(" AND "))
    }
}

fn split_indexable_tokens(input: &str) -> Vec<String> {
    input
        .split(|character: char| !character.is_alphanumeric() && character != '_')
        .filter(|token| !token.is_empty())
        .map(ToString::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_arbitrary_queries_for_fts5() {
        assert_eq!(
            build_fts5_query("sqlite fts5").as_deref(),
            Some("\"sqlite\"* AND \"fts5\"*")
        );
        assert_eq!(
            build_fts5_query("\"exact phrase\" AND NOT OR").as_deref(),
            Some("\"exact phrase\" AND \"AND\"* AND \"NOT\"* AND \"OR\"*")
        );
        assert_eq!(
            build_fts5_query("C++ foo-bar/baz \"unclosed").as_deref(),
            Some("\"C\" AND \"foo\"* AND \"bar\"* AND \"baz\"* AND \"unclosed\"")
        );
        assert_eq!(build_fts5_query("   --- !!!   "), None);
    }

    #[test]
    fn default_index_path_is_outside_notes_root() {
        let root = std::env::temp_dir().join("second-brain-fake-root");
        let index_path = default_index_path(&root);
        assert!(!index_path.starts_with(&root));
        assert_eq!(
            index_path.file_name().and_then(|name| name.to_str()),
            Some("index.sqlite")
        );
    }
}
