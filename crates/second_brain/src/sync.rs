use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::SecondBrain;
use crate::SecondBrainError;
use crate::secrets::{ScanOptions, SecretFinding, scan_filename, scan_text};
use crate::storage::{
    atomic_write_file, create_private_dir_all, parse_markdown_note, read_bounded_note_bytes,
    render_markdown_note, title_fallback_from_path,
};

mod gate;
pub use gate::GitSyncGate;

const SYNC_ROOTS: &[&str] = &["notes", "_meta", SHARED_SETTINGS_DIR];
/// Every PC only writes its own file in here, so these files never conflict.
pub const SHARED_SETTINGS_DIR: &str = "settings/pcs";
static SYNC_CONFLICT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

static URL_CREDENTIALS_REGEX: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i-u:[a-z][a-z0-9+.-]*://)([^/ \t\r\n@]+)@").ok());

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedNote {
    pub path: String,
    pub findings: Vec<SecretFinding>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SyncState {
    UpToDate,
    Syncing,
    Offline { pending_changes: usize },
    Conflict { conflict_files: Vec<String> },
    BlockedSecret { blocked_notes: Vec<BlockedNote> },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncStatus {
    pub state: SyncState,
    pub last_synced_at: Option<String>,
    pub pending_changes: usize,
    pub conflict_files: Vec<String>,
    pub blocked_notes: Vec<BlockedNote>,
    pub last_error: Option<String>,
}

impl Default for SyncStatus {
    fn default() -> Self {
        Self {
            state: SyncState::UpToDate,
            last_synced_at: None,
            pending_changes: 0,
            conflict_files: Vec::new(),
            blocked_notes: Vec::new(),
            last_error: None,
        }
    }
}

pub type SyncStatusCallback = Arc<dyn Fn(SyncStatus) + Send + Sync>;

#[derive(Debug, Clone)]
pub struct GitSyncConfig {
    pub remote_name: String,
    /// Optional target branch name; when `None`, uses the currently checked out
    /// branch (or defaults to `"main"`).
    pub branch_name: Option<String>,
    /// Periodic fetch interval (defaults to 3 minutes).
    pub fetch_interval: Duration,
    /// Debounce delay after a local change before committing (defaults to 5 seconds).
    pub commit_debounce: Duration,
    /// Debounce delay after a commit before pushing (defaults to 10 seconds).
    pub push_debounce: Duration,
    /// Whether to run an initial fetch/sync immediately when the coordinator starts.
    pub initial_fetch: bool,
    /// Device label included in `.conflict-<timestamp>-<device>.md` copies.
    pub device_name: String,
}

impl Default for GitSyncConfig {
    fn default() -> Self {
        Self {
            remote_name: "origin".to_string(),
            branch_name: None,
            fetch_interval: Duration::from_secs(180),
            commit_debounce: Duration::from_secs(5),
            push_debounce: Duration::from_secs(10),
            initial_fetch: true,
            device_name: default_device_name(),
        }
    }
}

fn default_device_name() -> String {
    let raw = std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "device".to_string());
    let cleaned: String = raw
        .chars()
        .filter(|character| {
            character.is_ascii_alphanumeric() || *character == '-' || *character == '_'
        })
        .take(24)
        .map(|character| character.to_ascii_lowercase())
        .collect();
    if cleaned.is_empty() {
        "device".to_string()
    } else {
        cleaned
    }
}

enum SyncCommand {
    LocalChange,
    SyncNow(mpsc::Sender<Result<SyncStatus, SecondBrainError>>),
    Shutdown,
}

/// Serialized Git sync coordinator for a `SecondBrain` repository.
/// Runs all git operations strictly one at a time on a dedicated background
/// thread, syncing only `notes/`, `_meta/` and the shared settings in `settings/pcs/`,
/// while leaving the rest of `settings/` untouched.
pub struct GitSyncCoordinator {
    brain: Arc<SecondBrain>,
    status: Arc<RwLock<SyncStatus>>,
    command_sender: mpsc::Sender<SyncCommand>,
    stop_flag: Arc<AtomicBool>,
    worker_thread: Option<JoinHandle<()>>,
}

impl GitSyncCoordinator {
    pub fn start(
        brain: Arc<SecondBrain>,
        config: GitSyncConfig,
        on_status: Option<SyncStatusCallback>,
    ) -> Result<Self, SecondBrainError> {
        Self::start_with_gate(brain, config, on_status, Arc::default())
    }

    pub fn start_with_gate(
        brain: Arc<SecondBrain>,
        config: GitSyncConfig,
        on_status: Option<SyncStatusCallback>,
        gate: Arc<GitSyncGate>,
    ) -> Result<Self, SecondBrainError> {
        let repo_root = brain.root_dir().to_path_buf();
        if !repo_root.join(".git").exists() {
            return Err(SecondBrainError::Sync(format!(
                "Directory is not a Git repository: {}",
                repo_root.display()
            )));
        }
        validate_git_ref_component(&config.remote_name, "remote name")?;
        if let Some(branch) = config.branch_name.as_deref() {
            let trimmed = branch.trim();
            if !trimmed.is_empty() {
                validate_git_ref_component(trimmed, "branch name")?;
            }
        }

        let hooks_parent = brain
            .index_path()
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| {
                crate::index::default_index_path(brain.root_dir())
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(crate::index::private_fallback_temp_dir)
            });
        let empty_hooks_dir = hooks_parent.join("empty-git-hooks");
        create_private_dir_all(&empty_hooks_dir)?;

        let status = Arc::new(RwLock::new(SyncStatus::default()));
        let (command_sender, command_receiver) = mpsc::channel::<SyncCommand>();
        let stop_flag = Arc::new(AtomicBool::new(false));

        // Automatically trigger debounced commit+push on writes/appends/creates/moves.
        let notifier_sender = command_sender.clone();
        let notifier_gate = gate.clone();
        brain.set_sync_notifier(Some(Arc::new(move || {
            if !notifier_gate.is_paused()
                && let Err(error) = notifier_sender.send(SyncCommand::LocalChange)
            {
                log::debug!("Git sync coordinator channel closed: {error}");
            }
        })));

        let worker_brain = brain.clone();
        let worker_status = status.clone();
        let worker_stop = stop_flag.clone();

        let worker_thread = thread::Builder::new()
            .name("second-brain-git-sync".to_string())
            .spawn(move || {
                run_sync_loop(
                    worker_brain,
                    config,
                    empty_hooks_dir,
                    worker_status,
                    on_status,
                    command_receiver,
                    worker_stop,
                    gate,
                );
            })
            .map_err(|error| SecondBrainError::Sync(error.to_string()))?;

        Ok(Self {
            brain,
            status,
            command_sender,
            stop_flag,
            worker_thread: Some(worker_thread),
        })
    }

    pub fn status(&self) -> SyncStatus {
        self.status.read().clone()
    }

    /// Notifies the coordinator that files inside `notes/` or `_meta/` changed
    /// (for example from an external editor or watcher event), scheduling a
    /// debounced secret-checked commit and push.
    pub fn notify_local_change(&self) {
        if let Err(error) = self.command_sender.send(SyncCommand::LocalChange) {
            log::debug!("Git sync coordinator stopped before local change notification: {error}");
        }
    }

    /// Runs an immediate, serialized full sync cycle (secret-checked commit,
    /// fetch, lossless merge/conflict preservation, push, and FTS5 index sync).
    pub fn sync_now(&self) -> Result<SyncStatus, SecondBrainError> {
        let (reply_sender, reply_receiver) = mpsc::channel();
        self.command_sender
            .send(SyncCommand::SyncNow(reply_sender))
            .map_err(|_| {
                SecondBrainError::Sync("Git sync coordinator is no longer running".to_string())
            })?;
        reply_receiver.recv().map_err(|_| {
            SecondBrainError::Sync("Git sync coordinator stopped before replying".to_string())
        })?
    }

    pub fn shutdown(mut self) {
        self.stop_inner();
    }

    fn stop_inner(&mut self) {
        if self.stop_flag.swap(true, Ordering::SeqCst) {
            return;
        }
        self.brain.set_sync_notifier(None);
        if let Err(error) = self.command_sender.send(SyncCommand::Shutdown) {
            log::debug!("Git sync shutdown command skipped (already closed): {error}");
        }
        if let Some(handle) = self.worker_thread.take()
            && let Err(error) = handle.join()
        {
            log::warn!("Git sync coordinator thread panicked during shutdown: {error:?}");
        }
    }
}

impl Drop for GitSyncCoordinator {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct SyncEngine {
    brain: Arc<SecondBrain>,
    config: GitSyncConfig,
    empty_hooks_dir: PathBuf,
    status: Arc<RwLock<SyncStatus>>,
    on_status: Option<SyncStatusCallback>,
}

fn run_sync_loop(
    brain: Arc<SecondBrain>,
    config: GitSyncConfig,
    empty_hooks_dir: PathBuf,
    status: Arc<RwLock<SyncStatus>>,
    on_status: Option<SyncStatusCallback>,
    command_receiver: mpsc::Receiver<SyncCommand>,
    stop_flag: Arc<AtomicBool>,
    gate: Arc<GitSyncGate>,
) {
    let engine = SyncEngine {
        brain,
        config: config.clone(),
        empty_hooks_dir,
        status,
        on_status,
    };

    let mut commit_due: Option<Instant> = None;
    let mut push_due: Option<Instant> = None;
    let mut offline_failures: u32 = 0;

    if config.initial_fetch
        && let Some(_permit) = gate.enter()
    {
        let initial = engine.run_full_sync();
        if matches!(initial.state, SyncState::Offline { .. }) {
            offline_failures = 1;
        }
    }

    let mut next_fetch_due = Instant::now() + compute_next_fetch_delay(&config, offline_failures);

    while !stop_flag.load(Ordering::Relaxed) {
        let now = Instant::now();
        let next_deadline = [commit_due, push_due, Some(next_fetch_due)]
            .into_iter()
            .flatten()
            .min()
            .unwrap_or(now + Duration::from_secs(1));
        let wait_duration = next_deadline.saturating_duration_since(now);

        let command = command_receiver.recv_timeout(wait_duration);
        let Some(_permit) = gate.enter() else {
            commit_due = None;
            push_due = None;
            next_fetch_due = Instant::now() + compute_next_fetch_delay(&config, 0);
            match command {
                Ok(SyncCommand::Shutdown) | Err(mpsc::RecvTimeoutError::Disconnected) => break,
                Ok(SyncCommand::SyncNow(reply)) => {
                    let error = SecondBrainError::Sync("Git sync is paused in server mode".into());
                    if reply.send(Err(error)).is_err() {
                        log::debug!("Caller dropped sync_now receiver");
                    }
                }
                Ok(SyncCommand::LocalChange) | Err(mpsc::RecvTimeoutError::Timeout) => {}
            }
            continue;
        };
        match command {
            Ok(SyncCommand::Shutdown) => break,
            Ok(SyncCommand::LocalChange) => {
                commit_due = Some(Instant::now() + config.commit_debounce);
            }
            Ok(SyncCommand::SyncNow(reply_sender)) => {
                commit_due = None;
                push_due = None;
                let result = engine.run_full_sync();
                if matches!(result.state, SyncState::Offline { .. }) {
                    offline_failures = offline_failures.saturating_add(1);
                } else {
                    offline_failures = 0;
                }
                next_fetch_due =
                    Instant::now() + compute_next_fetch_delay(&config, offline_failures);
                if let Err(error) = reply_sender.send(Ok(result)) {
                    log::debug!("Caller dropped sync_now receiver: {error}");
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let tick_now = Instant::now();

                if commit_due.is_some_and(|due| tick_now >= due) {
                    commit_due = None;
                    let committed = engine.run_commit_step();
                    if committed {
                        push_due = Some(Instant::now() + config.push_debounce);
                    }
                }

                if push_due.is_some_and(|due| tick_now >= due) {
                    push_due = None;
                    let result = engine.run_full_sync();
                    if matches!(result.state, SyncState::Offline { .. }) {
                        offline_failures = offline_failures.saturating_add(1);
                    } else {
                        offline_failures = 0;
                    }
                    next_fetch_due =
                        Instant::now() + compute_next_fetch_delay(&config, offline_failures);
                } else if tick_now >= next_fetch_due {
                    let result = engine.run_full_sync();
                    if matches!(result.state, SyncState::Offline { .. }) {
                        offline_failures = offline_failures.saturating_add(1);
                    } else {
                        offline_failures = 0;
                    }
                    next_fetch_due =
                        Instant::now() + compute_next_fetch_delay(&config, offline_failures);
                }
            }
        }
    }
}

fn compute_next_fetch_delay(config: &GitSyncConfig, offline_failures: u32) -> Duration {
    if offline_failures == 0 {
        return config.fetch_interval.max(Duration::from_millis(50));
    }
    let base_secs = config.fetch_interval.as_secs().clamp(1, 10);
    let factor = 1u64
        .checked_shl((offline_failures - 1).min(5))
        .unwrap_or(32);
    let backoff = Duration::from_secs(base_secs.saturating_mul(factor));
    backoff.min(config.fetch_interval.max(Duration::from_millis(50)))
}

impl SyncEngine {
    fn repo_dir(&self) -> &Path {
        self.brain.root_dir()
    }

    fn publish_status(&self, new_status: SyncStatus) {
        let changed = {
            let mut guard = self.status.write();
            let changed = *guard != new_status;
            *guard = new_status.clone();
            changed
        };
        if changed && let Some(callback) = self.on_status.as_ref() {
            callback(new_status);
        }
    }

    fn mark_syncing(&self) {
        let mut current = self.status.read().clone();
        current.state = SyncState::Syncing;
        self.publish_status(current);
    }

    fn run_commit_step(&self) -> bool {
        self.mark_syncing();
        let branch = self.resolve_branch_name();
        let commit_report = self.commit_safe_changes();
        let blocked_notes = commit_report.blocked_notes;
        let last_error = commit_report.error;

        if let Err(error) = self.brain.sync_index() {
            log::warn!("Failed to refresh FTS5 index after local commit: {error}");
        }

        let pending_changes = self.count_pending_changes(&branch, &blocked_notes);
        let conflict_files = self.current_conflict_paths();
        let previous = self.status.read().clone();
        let was_offline = matches!(previous.state, SyncState::Offline { .. });

        let state = choose_sync_state(
            was_offline,
            pending_changes,
            &conflict_files,
            &blocked_notes,
        );

        self.publish_status(SyncStatus {
            state,
            last_synced_at: previous.last_synced_at,
            pending_changes,
            conflict_files,
            blocked_notes,
            last_error,
        });

        commit_report.created_commit || pending_changes > 0
    }

    fn run_full_sync(&self) -> SyncStatus {
        self.mark_syncing();
        let branch = self.resolve_branch_name();

        let commit_report = self.commit_safe_changes();
        let blocked_notes = commit_report.blocked_notes;
        let mut last_error = commit_report.error;

        let mut is_offline = false;
        if let Err(error) = self.validate_remote_urls(&self.config.remote_name) {
            is_offline = true;
            last_error = Some(redact_git_message(&error.to_string()));
        } else {
            let fetch_output = self.run_git(&["fetch", "--", &self.config.remote_name]);
            match fetch_output {
                Ok(output) if output.status.success() => {}
                Ok(output) => {
                    is_offline = true;
                    last_error = Some(redact_git_message(&stderr_string(&output)));
                }
                Err(error) => {
                    is_offline = true;
                    last_error = Some(redact_git_message(&error.to_string()));
                }
            }
        }

        if !is_offline && let Err(error) = self.integrate_remote(&branch, &blocked_notes) {
            last_error = Some(redact_git_message(&error.to_string()));
        }

        if !is_offline && self.has_head() {
            let needs_push =
                self.commits_ahead_of_remote(&branch) > 0 || !self.remote_branch_exists(&branch);
            if needs_push {
                let push_args = [
                    "push",
                    "--no-verify",
                    "-u",
                    "--",
                    &self.config.remote_name,
                    &branch,
                ];
                match self.run_git(&push_args) {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => {
                        let message = redact_git_message(&stderr_string(&output));
                        if is_non_fast_forward_error(&message) {
                            // Remote advanced between fetch and push; fetch + integrate once more and retry push.
                            if self.validate_remote_urls(&self.config.remote_name).is_ok()
                                && let Ok(refetch) =
                                    self.run_git(&["fetch", "--", &self.config.remote_name])
                                && refetch.status.success()
                                && self.integrate_remote(&branch, &blocked_notes).is_ok()
                                && let Ok(retry_push) = self.run_git(&push_args)
                                && retry_push.status.success()
                            {
                            } else {
                                is_offline = true;
                                last_error = Some(message);
                            }
                        } else {
                            is_offline = true;
                            last_error = Some(message);
                        }
                    }
                    Err(error) => {
                        is_offline = true;
                        last_error = Some(redact_git_message(&error.to_string()));
                    }
                }
            }
        }

        if let Err(error) = self.brain.sync_index() {
            log::warn!("Failed to sync FTS5 index after git sync: {error}");
        }

        let pending_changes = self.count_pending_changes(&branch, &blocked_notes);
        let conflict_files = self.current_conflict_paths();
        let state = choose_sync_state(is_offline, pending_changes, &conflict_files, &blocked_notes);
        let last_synced_at = if !is_offline {
            Some(now_rfc3339())
        } else {
            self.status.read().last_synced_at.clone()
        };

        let final_status = SyncStatus {
            state,
            last_synced_at,
            pending_changes,
            conflict_files,
            blocked_notes,
            last_error: if is_offline || last_error.is_some() {
                last_error
            } else {
                None
            },
        };
        self.publish_status(final_status.clone());
        final_status
    }

    fn validate_remote_urls(&self, remote_name: &str) -> Result<(), SecondBrainError> {
        validate_git_ref_component(remote_name, "remote name")?;
        for config_key in [
            format!("remote.{remote_name}.url"),
            format!("remote.{remote_name}.pushurl"),
        ] {
            let output = self.run_git(&["config", "--get-all", &config_key])?;
            if !output.status.success() {
                continue;
            }
            for line in String::from_utf8_lossy(&output.stdout).lines() {
                let trimmed = line.trim();
                if !trimmed.is_empty() {
                    validate_remote_url_safety(trimmed)?;
                }
            }
        }
        Ok(())
    }

    fn resolve_branch_name(&self) -> String {
        if let Some(branch) = self.config.branch_name.as_deref() {
            let trimmed = branch.trim();
            if is_valid_git_ref_component(trimmed) {
                return trimmed.to_string();
            }
        }
        if let Ok(output) = self.run_git(&["symbolic-ref", "--short", "HEAD"])
            && output.status.success()
        {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if is_valid_git_ref_component(&name) {
                return name;
            }
        }
        "main".to_string()
    }

    fn has_head(&self) -> bool {
        self.run_git(&["rev-parse", "--verify", "HEAD"])
            .is_ok_and(|output| output.status.success())
    }

    fn remote_ref(&self, branch: &str) -> String {
        format!("{}/{branch}", self.config.remote_name)
    }

    fn remote_branch_exists(&self, branch: &str) -> bool {
        let remote_ref = self.remote_ref(branch);
        self.run_git(&["rev-parse", "--verify", &remote_ref])
            .is_ok_and(|output| output.status.success())
    }

    fn commits_ahead_of_remote(&self, branch: &str) -> usize {
        if !self.has_head() {
            return 0;
        }
        let range = if self.remote_branch_exists(branch) {
            format!("{}..HEAD", self.remote_ref(branch))
        } else {
            "HEAD".to_string()
        };
        let Ok(output) = self.run_git(&["rev-list", "--count", &range]) else {
            return 0;
        };
        if !output.status.success() {
            return 0;
        }
        String::from_utf8_lossy(&output.stdout)
            .trim()
            .parse::<usize>()
            .unwrap_or(0)
    }

    fn unstage_single_path(&self, relative_path: &str) {
        let unstage_result = if self.has_head() {
            self.run_git(&["reset", "HEAD", "--", relative_path])
        } else {
            self.run_git(&["rm", "--cached", "--ignore-unmatch", "--", relative_path])
        };
        if let Err(error) = unstage_result {
            log::warn!("Failed to unstage blocked note {relative_path}: {error}");
        }
    }

    fn commit_safe_changes(&self) -> CommitStepReport {
        let changed_paths = match self.list_changed_sync_paths() {
            Ok(paths) => paths,
            Err(error) => {
                return CommitStepReport {
                    created_commit: false,
                    blocked_notes: Vec::new(),
                    error: Some(redact_git_message(&error.to_string())),
                };
            }
        };

        if changed_paths.is_empty() {
            return CommitStepReport::default();
        }

        let mut safe_paths = Vec::new();
        let mut blocked_notes = Vec::new();

        for relative_path in changed_paths {
            if !is_sync_managed_path(&relative_path) {
                continue;
            }

            match has_symlink_component(self.repo_dir(), &relative_path) {
                Ok(true) => {
                    self.unstage_single_path(&relative_path);
                    blocked_notes.push(BlockedNote {
                        path: relative_path,
                        findings: vec![SecretFinding {
                            rule: "symlink_rejected".to_string(),
                            description: "Symbolic links inside notes/ or _meta/ are never synced"
                                .to_string(),
                            line: 0,
                            column: 0,
                        }],
                    });
                    continue;
                }
                Ok(false) => {}
                Err(_) => {
                    self.unstage_single_path(&relative_path);
                    blocked_notes.push(BlockedNote {
                        path: relative_path,
                        findings: vec![SecretFinding {
                            rule: "unreadable_path".to_string(),
                            description: "Path metadata could not be verified before commit"
                                .to_string(),
                            line: 0,
                            column: 0,
                        }],
                    });
                    continue;
                }
            }

            let absolute_path = self.repo_dir().join(&relative_path);
            let metadata = match fs::symlink_metadata(&absolute_path) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    safe_paths.push(relative_path);
                    continue;
                }
                Err(_) => {
                    self.unstage_single_path(&relative_path);
                    blocked_notes.push(BlockedNote {
                        path: relative_path,
                        findings: vec![SecretFinding {
                            rule: "unreadable_file".to_string(),
                            description: "File metadata could not be read for secret scanning"
                                .to_string(),
                            line: 0,
                            column: 0,
                        }],
                    });
                    continue;
                }
            };

            if metadata.file_type().is_symlink() {
                self.unstage_single_path(&relative_path);
                blocked_notes.push(BlockedNote {
                    path: relative_path,
                    findings: vec![SecretFinding {
                        rule: "symlink_rejected".to_string(),
                        description: "Symbolic links inside notes/ or _meta/ are never synced"
                            .to_string(),
                        line: 0,
                        column: 0,
                    }],
                });
                continue;
            }
            if !metadata.file_type().is_file() {
                continue;
            }

            let mut findings = scan_filename(&relative_path);
            match read_bounded_note_bytes(&absolute_path) {
                Ok(bytes) => match std::str::from_utf8(&bytes) {
                    Ok(text) => findings.extend(scan_text(
                        text,
                        // Disallow inline HTML override markers during automated Git commits
                        // so externally dropped files cannot self-exempt from secret scanning.
                        ScanOptions {
                            allow_inline_override: false,
                        },
                    )),
                    Err(_) => findings.push(SecretFinding {
                        rule: "non_utf8_unscannable".to_string(),
                        description: "Non-UTF-8 file cannot be scanned for secrets".to_string(),
                        line: 0,
                        column: 0,
                    }),
                },
                Err(_) => findings.push(SecretFinding {
                    rule: "unreadable_or_oversized".to_string(),
                    description: "File could not be read within size limits for secret scanning"
                        .to_string(),
                    line: 0,
                    column: 0,
                }),
            }

            if !findings.is_empty() {
                self.unstage_single_path(&relative_path);
                blocked_notes.push(BlockedNote {
                    path: relative_path,
                    findings,
                });
            } else {
                safe_paths.push(relative_path);
            }
        }

        if safe_paths.is_empty() {
            return CommitStepReport {
                created_commit: false,
                blocked_notes,
                error: None,
            };
        }

        let mut add_args: Vec<&str> = Vec::with_capacity(safe_paths.len() + 3);
        add_args.push("add");
        add_args.push("-A");
        add_args.push("--");
        for path in &safe_paths {
            add_args.push(path.as_str());
        }
        if let Err(error) = self.run_git_checked(&add_args) {
            return CommitStepReport {
                created_commit: false,
                blocked_notes,
                error: Some(redact_git_message(&error.to_string())),
            };
        }

        let commit_message = build_commit_message(&safe_paths, &self.config.device_name);

        let commit_result = if self.has_head() {
            let mut commit_args: Vec<&str> = Vec::with_capacity(safe_paths.len() + 6);
            commit_args.push("commit");
            commit_args.push("--no-verify");
            commit_args.push("--only");
            commit_args.push("-m");
            commit_args.push(&commit_message);
            commit_args.push("--");
            for path in &safe_paths {
                commit_args.push(path.as_str());
            }
            self.run_git(&commit_args)
        } else {
            if let Err(error) = self.unstage_cached_paths_not_in(&safe_paths) {
                return CommitStepReport {
                    created_commit: false,
                    blocked_notes,
                    error: Some(redact_git_message(&error.to_string())),
                };
            }
            self.run_git(&["commit", "--no-verify", "-m", &commit_message])
        };

        match commit_result {
            Ok(output) if output.status.success() => CommitStepReport {
                created_commit: true,
                blocked_notes,
                error: None,
            },
            Ok(output) => {
                let combined = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&output.stdout),
                    stderr_string(&output)
                );
                if combined.to_ascii_lowercase().contains("nothing to commit") {
                    CommitStepReport {
                        created_commit: false,
                        blocked_notes,
                        error: None,
                    }
                } else {
                    CommitStepReport {
                        created_commit: false,
                        blocked_notes,
                        error: Some(redact_git_message(&combined)),
                    }
                }
            }
            Err(error) => CommitStepReport {
                created_commit: false,
                blocked_notes,
                error: Some(redact_git_message(&error.to_string())),
            },
        }
    }

    fn unstage_cached_paths_not_in(&self, safe_paths: &[String]) -> Result<(), SecondBrainError> {
        let safe_set: BTreeSet<&str> = safe_paths.iter().map(String::as_str).collect();
        let output = self.run_git_checked(&["diff", "--cached", "--name-only", "-z"])?;
        let unexpected_paths: Vec<String> = output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|slice| !slice.is_empty())
            .map(|slice| String::from_utf8_lossy(slice).replace('\\', "/"))
            .filter(|path| !safe_set.contains(path.as_str()))
            .collect();

        if unexpected_paths.is_empty() {
            return Ok(());
        }

        let mut args: Vec<&str> = vec!["rm", "--cached", "--ignore-unmatch", "--"];
        for path in &unexpected_paths {
            args.push(path.as_str());
        }
        self.run_git_checked(&args)?;
        Ok(())
    }

    fn integrate_remote(
        &self,
        branch: &str,
        blocked_notes: &[BlockedNote],
    ) -> Result<(), SecondBrainError> {
        if !self.remote_branch_exists(branch) {
            return Ok(());
        }
        let remote_ref = self.remote_ref(branch);

        if !self.has_head() {
            self.run_git_checked(&["checkout", "-B", branch, &remote_ref])?;
            return Ok(());
        }

        let head_sha = self.rev_parse("HEAD")?;
        let remote_sha = self.rev_parse(&remote_ref)?;
        if head_sha == remote_sha {
            return Ok(());
        }
        let nothing_new = self
            .run_git(&["merge-base", "--is-ancestor", &remote_sha, &head_sha])?
            .status
            .success();
        if nothing_new {
            return Ok(());
        }

        if !blocked_notes.is_empty() {
            let incoming_files = self.list_diff_paths("HEAD", &remote_ref)?;
            let blocked_set: BTreeSet<&str> = blocked_notes
                .iter()
                .map(|note| note.path.as_str())
                .collect();
            if incoming_files
                .iter()
                .any(|path| blocked_set.contains(path.as_str()))
            {
                return Ok(());
            }
        }

        let incoming_files = self.list_diff_paths("HEAD", &remote_ref)?;
        let foreign_settings: Vec<String> = incoming_files
            .into_iter()
            .filter(|path| path == "settings" || path.starts_with("settings/"))
            .filter(|path| !is_sync_managed_path(path))
            .collect();

        if foreign_settings.is_empty() {
            let merge_output = self.run_git(&["merge", "--no-verify", "--no-edit", &remote_ref])?;
            if merge_output.status.success() {
                return Ok(());
            }

            if let Err(error) = self.resolve_merge_conflicts_losslessly() {
                if let Err(abort_error) = self.run_git(&["merge", "--abort"]) {
                    log::warn!("Failed to abort git merge after conflict error: {abort_error}");
                }
                return Err(error);
            }
            return Ok(());
        }

        let merge_output = self.run_git(&[
            "merge",
            "--no-verify",
            "--no-commit",
            "--no-ff",
            &remote_ref,
        ])?;
        if !merge_output.status.success() {
            if let Err(error) = self.resolve_merge_conflicts_losslessly() {
                if let Err(abort_error) = self.run_git(&["merge", "--abort"]) {
                    log::warn!("Failed to abort git merge after conflict error: {abort_error}");
                }
                return Err(error);
            }
            return Ok(());
        }

        for path in &foreign_settings {
            let in_head = self
                .run_git(&["cat-file", "-e", &format!("HEAD:{path}")])?
                .status
                .success();
            if in_head {
                self.run_git_checked(&["checkout", "HEAD", "--", path])?;
            }
        }
        self.run_git_checked(&["commit", "--no-verify", "--no-edit"])?;
        Ok(())
    }

    fn resolve_merge_conflicts_losslessly(&self) -> Result<(), SecondBrainError> {
        let unmerged_output =
            self.run_git_checked(&["diff", "--name-only", "-z", "--diff-filter=U"])?;
        let conflicted_paths: Vec<String> = unmerged_output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|slice| !slice.is_empty())
            .map(|slice| String::from_utf8_lossy(slice).replace('\\', "/"))
            .collect();

        if conflicted_paths.is_empty() {
            return Err(SecondBrainError::Sync(
                "Git merge failed without unmerged conflict paths".to_string(),
            ));
        }

        for relative_path in &conflicted_paths {
            if !has_safe_relative_components(relative_path)
                || has_symlink_component(self.repo_dir(), relative_path)?
            {
                return Err(SecondBrainError::Sync(format!(
                    "Refusing to resolve merge conflict on unsafe or symlinked path: {relative_path}"
                )));
            }

            let local_bytes = self.git_show_stage(2, relative_path);
            let remote_bytes = self.git_show_stage(3, relative_path);
            let absolute_path = self.repo_dir().join(relative_path);

            if !is_sync_managed_path(relative_path) {
                if let Some(bytes) = local_bytes {
                    // Git left its conflict markers in the file on disk.
                    atomic_write_file(&absolute_path, &bytes)?;
                    self.run_git_checked(&["add", "--", relative_path])?;
                } else if let Err(error) =
                    self.run_git(&["rm", "--cached", "--ignore-unmatch", "--", relative_path])
                {
                    log::warn!("Failed to unstage unmerged non-sync path {relative_path}: {error}");
                }
                continue;
            }

            match (local_bytes, remote_bytes) {
                (Some(local), Some(remote)) => {
                    atomic_write_file(&absolute_path, &remote)?;
                    let conflict_relative = self.write_conflict_copy(relative_path, &local)?;
                    self.run_git_checked(&["add", "--", relative_path, &conflict_relative])?;
                }
                (Some(local), None) => {
                    atomic_write_file(&absolute_path, &local)?;
                    self.run_git_checked(&["add", "--", relative_path])?;
                }
                (None, Some(remote)) => {
                    atomic_write_file(&absolute_path, &remote)?;
                    self.run_git_checked(&["add", "--", relative_path])?;
                }
                (None, None) => {
                    if let Err(error) = self.run_git(&["rm", "-f", "--", relative_path]) {
                        log::warn!("Failed to remove both-deleted path {relative_path}: {error}");
                    }
                }
            }
        }

        self.run_git_checked(&[
            "commit",
            "--no-verify",
            "--no-edit",
            "-m",
            &format!(
                "sb(sync): preserve both versions on conflict [{}]",
                self.config.device_name
            ),
        ])?;

        Ok(())
    }

    fn write_conflict_copy(
        &self,
        original_repo_path: &str,
        local_bytes: &[u8],
    ) -> Result<String, SecondBrainError> {
        let now: DateTime<Utc> = SystemTime::now().into();
        let timestamp = now.format("%Y%m%d-%H%M%S");
        let sequence = SYNC_CONFLICT_SEQUENCE.fetch_add(1, Ordering::Relaxed);
        let device = &self.config.device_name;

        let (conflict_repo_path, output_bytes) = if let Some(note_relative) =
            original_repo_path.strip_prefix("notes/")
            && note_relative.to_ascii_lowercase().ends_with(".md")
        {
            let stem = note_relative.strip_suffix(".md").unwrap_or(note_relative);
            let conflict_note_rel = format!("{stem}.conflict-{timestamp}-{device}-{sequence}.md");
            let conflict_repo_rel = format!("notes/{conflict_note_rel}");

            let rendered_bytes = match parse_markdown_note(
                local_bytes,
                &title_fallback_from_path(note_relative),
                project_from_note_relative(note_relative),
            ) {
                Ok(parsed) => {
                    let mut frontmatter = parsed.frontmatter;
                    if frontmatter.title.is_none() {
                        frontmatter.title = Some(parsed.title);
                    }
                    frontmatter.conflict_of = Some(note_relative.to_string());
                    match render_markdown_note(&frontmatter, &parsed.body) {
                        Ok(rendered) => rendered.into_bytes(),
                        Err(_) => local_bytes.to_vec(),
                    }
                }
                Err(_) => local_bytes.to_vec(),
            };

            (conflict_repo_rel, rendered_bytes)
        } else {
            let path = Path::new(original_repo_path);
            let extension = path.extension().and_then(|ext| ext.to_str());
            let conflict_repo_rel = match extension {
                Some(ext) => {
                    let stem = original_repo_path
                        .strip_suffix(&format!(".{ext}"))
                        .unwrap_or(original_repo_path);
                    format!("{stem}.conflict-{timestamp}-{device}-{sequence}.{ext}")
                }
                None => format!("{original_repo_path}.conflict-{timestamp}-{device}-{sequence}"),
            };
            (conflict_repo_rel, local_bytes.to_vec())
        };

        let conflict_abs = self.repo_dir().join(&conflict_repo_path);
        atomic_write_file(&conflict_abs, &output_bytes)?;
        Ok(conflict_repo_path)
    }

    fn git_show_stage(&self, stage: u8, relative_path: &str) -> Option<Vec<u8>> {
        let spec = format!(":{stage}:{relative_path}");
        let output = self.run_git(&["show", &spec]).ok()?;
        if output.status.success() {
            Some(output.stdout)
        } else {
            None
        }
    }

    fn rev_parse(&self, reference: &str) -> Result<String, SecondBrainError> {
        let output = self.run_git_checked(&["rev-parse", reference])?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    fn list_diff_paths(&self, from: &str, to: &str) -> Result<Vec<String>, SecondBrainError> {
        let output = self.run_git_checked(&["diff", "--name-only", "-z", from, to])?;
        Ok(output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|slice| !slice.is_empty())
            .map(|slice| String::from_utf8_lossy(slice).replace('\\', "/"))
            .collect())
    }

    fn list_changed_sync_paths(&self) -> Result<Vec<String>, SecondBrainError> {
        let mut args = vec!["status", "--porcelain=v1", "-z", "-uall", "--"];
        for root in SYNC_ROOTS {
            if self.repo_dir().join(root).exists() || self.has_head() {
                args.push(root);
            }
        }
        if args.len() == 5 {
            return Ok(Vec::new());
        }

        let output = self.run_git_checked(&args)?;
        Ok(parse_porcelain_z_paths(&output.stdout))
    }

    fn count_pending_changes(&self, branch: &str, blocked_notes: &[BlockedNote]) -> usize {
        let commits_ahead = self.commits_ahead_of_remote(branch);
        let blocked_set: BTreeSet<&str> = blocked_notes
            .iter()
            .map(|note| note.path.as_str())
            .collect();
        let uncommitted_safe = self
            .list_changed_sync_paths()
            .unwrap_or_default()
            .into_iter()
            .filter(|path| is_sync_managed_path(path) && !blocked_set.contains(path.as_str()))
            .count();
        commits_ahead + uncommitted_safe
    }

    fn current_conflict_paths(&self) -> Vec<String> {
        self.brain
            .list_conflicts()
            .unwrap_or_default()
            .into_iter()
            .map(|conflict| conflict.path)
            .collect()
    }

    fn run_git(&self, args: &[&str]) -> Result<Output, SecondBrainError> {
        let hooks_config = format!("core.hooksPath={}", self.empty_hooks_dir.display());
        let mut command = util::command::new_command("git");
        command
            .current_dir(self.repo_dir())
            // Disable local/synced hooks, fsmonitor, symlinks, and dangerous transports (ext::, http://, git://).
            .args([
                "-c",
                "core.fsmonitor=false",
                "-c",
                "core.symlinks=false",
                "-c",
                hooks_config.as_str(),
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.https.allow=always",
                "-c",
                "protocol.ssh.allow=always",
                "-c",
                "protocol.file.allow=always",
            ])
            .args(args)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_EDITOR", ":")
            .env("GIT_PAGER", "cat")
            .env("GIT_ATTR_NOSYSTEM", "1");

        for variable in [
            "GIT_DIR",
            "GIT_WORK_TREE",
            "GIT_INDEX_FILE",
            "GIT_COMMON_DIR",
            "GIT_OBJECT_DIRECTORY",
            "GIT_ALTERNATE_OBJECT_DIRECTORIES",
            "GIT_CURL_VERBOSE",
            "GIT_TRACE",
            "GIT_TRACE_PACKET",
            "GIT_TRACE_CURL",
        ] {
            command.env_remove(variable);
        }

        smol::block_on(command.output())
            .map_err(|error| SecondBrainError::Sync(format!("Failed to execute git: {error}")))
    }

    fn run_git_checked(&self, args: &[&str]) -> Result<Output, SecondBrainError> {
        let output = self.run_git(args)?;
        if !output.status.success() {
            return Err(SecondBrainError::Sync(redact_git_message(&stderr_string(
                &output,
            ))));
        }
        Ok(output)
    }
}

#[derive(Default)]
struct CommitStepReport {
    created_commit: bool,
    blocked_notes: Vec<BlockedNote>,
    error: Option<String>,
}

fn choose_sync_state(
    is_offline: bool,
    pending_changes: usize,
    conflict_files: &[String],
    blocked_notes: &[BlockedNote],
) -> SyncState {
    if !blocked_notes.is_empty() {
        return SyncState::BlockedSecret {
            blocked_notes: blocked_notes.to_vec(),
        };
    }
    if !conflict_files.is_empty() {
        return SyncState::Conflict {
            conflict_files: conflict_files.to_vec(),
        };
    }
    if is_offline {
        return SyncState::Offline { pending_changes };
    }
    SyncState::UpToDate
}

fn is_valid_git_ref_component(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 128
        || value.starts_with('-')
        || value.starts_with('.')
        || value.starts_with('/')
        || value.ends_with('/')
        || value.ends_with('.')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("//")
        || value.contains("@{")
    {
        return false;
    }
    !value.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '\\' | ':' | '?' | '*' | '[' | '~' | '^')
    })
}

fn validate_git_ref_component(value: &str, label: &str) -> Result<(), SecondBrainError> {
    if is_valid_git_ref_component(value) {
        Ok(())
    } else {
        Err(SecondBrainError::Sync(format!(
            "Invalid Git {label}: {value}"
        )))
    }
}

pub(crate) fn validate_remote_url_safety(raw_url: &str) -> Result<(), SecondBrainError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|character| character.is_control())
    {
        return Err(SecondBrainError::Sync(
            "Invalid Git remote URL configuration".to_string(),
        ));
    }
    if crate::project::is_unc_path(Path::new(trimmed)) {
        return Err(SecondBrainError::Sync(
            "Refusing network UNC Git remote path".to_string(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ext::") {
        return Err(SecondBrainError::Sync(
            "Refusing unsafe Git ext:: transport URL".to_string(),
        ));
    }
    if lower.starts_with("http://") || lower.starts_with("git://") {
        return Err(SecondBrainError::Sync(
            "Refusing unencrypted Git remote URL; use https:// or SSH instead".to_string(),
        ));
    }
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).map_err(|_| {
            SecondBrainError::Sync("Malformed Git remote URL configuration".to_string())
        })?;
        match parsed.scheme() {
            "https" => {
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(SecondBrainError::Sync(
                        "Refusing Git remote URL with embedded credentials; use your OS Git credential manager or SSH".to_string(),
                    ));
                }
            }
            "ssh" => {
                if parsed.password().is_some() {
                    return Err(SecondBrainError::Sync(
                        "Refusing SSH Git remote URL with embedded password".to_string(),
                    ));
                }
            }
            "file" => {
                if let Some(host) = parsed.host_str()
                    && !host.is_empty()
                    && !host.eq_ignore_ascii_case("localhost")
                {
                    return Err(SecondBrainError::Sync(
                        "Refusing remote SMB file:// Git URL".to_string(),
                    ));
                }
            }
            other => {
                return Err(SecondBrainError::Sync(format!(
                    "Unsupported Git remote URL scheme: {other}"
                )));
            }
        }
    }
    Ok(())
}

fn has_safe_relative_components(relative_path: &str) -> bool {
    if relative_path.is_empty()
        || relative_path.starts_with('/')
        || relative_path.ends_with('/')
        || relative_path.contains('\\')
        || relative_path
            .chars()
            .any(|character| character.is_control())
    {
        return false;
    }
    let components: Vec<Component<'_>> = Path::new(relative_path).components().collect();
    !components.is_empty()
        && components.iter().all(|component| match component {
            Component::Normal(segment) => segment
                .to_str()
                .is_some_and(|text| !text.is_empty() && text != "." && text != ".."),
            _ => false,
        })
}

fn has_symlink_component(repo_dir: &Path, relative_path: &str) -> Result<bool, SecondBrainError> {
    let mut current = repo_dir.to_path_buf();
    for component in Path::new(relative_path).components() {
        let Component::Normal(segment) = component else {
            return Ok(true);
        };
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            Err(source) => {
                return Err(SecondBrainError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(false)
}

fn is_sync_managed_path(relative_path: &str) -> bool {
    let normalized = relative_path.replace('\\', "/");
    if !has_safe_relative_components(&normalized) {
        return false;
    }
    // Never sync dotfiles (such as .gitattributes filter drivers or .gitmodules) inside notes/ or _meta/.
    if normalized
        .split('/')
        .any(|segment| segment.starts_with('.'))
    {
        return false;
    }
    if let Some(name) = normalized
        .strip_prefix(SHARED_SETTINGS_DIR)
        .and_then(|rest| rest.strip_prefix('/'))
    {
        return !name.contains('/') && name.ends_with(".json");
    }
    normalized.starts_with("notes/") || normalized.starts_with("_meta/")
}

fn project_from_note_relative(note_relative: &str) -> Option<&str> {
    let rest = note_relative.strip_prefix("projects/")?;
    rest.split_once('/').map(|(slug, _)| slug)
}

fn parse_porcelain_z_paths(raw: &[u8]) -> Vec<String> {
    let mut paths = BTreeSet::new();
    let mut parts = raw.split(|&byte| byte == 0);

    while let Some(entry) = parts.next() {
        if entry.len() < 4 {
            continue;
        }
        let status_x = entry[0];
        let status_y = entry[1];
        let primary = String::from_utf8_lossy(&entry[3..]).replace('\\', "/");
        if !primary.is_empty() {
            paths.insert(primary);
        }
        // Renames/copies emit an extra NUL-terminated original path in `-z` porcelain output.
        if matches!(status_x, b'R' | b'C') || matches!(status_y, b'R' | b'C') {
            if let Some(original) = parts.next() {
                let original_path = String::from_utf8_lossy(original).replace('\\', "/");
                if !original_path.is_empty() {
                    paths.insert(original_path);
                }
            }
        }
    }

    paths.into_iter().collect()
}

fn build_commit_message(safe_paths: &[String], device_name: &str) -> String {
    if safe_paths.len() == 1 {
        format!("sb(sync): update {} [{}]", safe_paths[0], device_name)
    } else {
        format!(
            "sb(sync): update {} files [{}]",
            safe_paths.len(),
            device_name
        )
    }
}

fn stderr_string(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        stderr
    }
}

fn is_non_fast_forward_error(message: &str) -> bool {
    let lower = message.to_ascii_lowercase();
    lower.contains("non-fast-forward")
        || lower.contains("fetch first")
        || lower.contains("rejected")
}

/// Strips embedded URL credentials and redacts any secret-looking lines from
/// git command errors so tokens are never stored or logged.
pub(crate) fn redact_git_message(raw: &str) -> String {
    let without_url_creds = match URL_CREDENTIALS_REGEX.as_ref() {
        Some(regex) => regex
            .replace_all(raw, |captures: &regex::Captures| {
                let full = captures.get(0).map_or("", |matched| matched.as_str());
                match full.find("://") {
                    Some(scheme_end) => format!("{}[REDACTED]@", &full[..scheme_end + 3]),
                    None => "[REDACTED]@".to_string(),
                }
            })
            .into_owned(),
        None => raw.to_string(),
    };

    without_url_creds
        .lines()
        .map(|line| {
            let findings = scan_text(
                line,
                ScanOptions {
                    allow_inline_override: false,
                },
            );
            if findings.is_empty() {
                line.to_string()
            } else {
                "[REDACTED GIT OUTPUT LINE]".to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn now_rfc3339() -> String {
    let now: DateTime<Utc> = SystemTime::now().into();
    now.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_path_filter_only_allows_notes_meta_and_shared_settings() {
        assert!(is_sync_managed_path("notes/shared/notes/hello.md"));
        assert!(is_sync_managed_path("notes/projects/demo/project.md"));
        assert!(is_sync_managed_path("_meta/projects.yaml"));
        assert!(is_sync_managed_path("settings/pcs/desktop.json"));
        assert!(!is_sync_managed_path("settings/pcs/desktop.toml"));
        assert!(!is_sync_managed_path("settings/pcs/nested/desktop.json"));
        assert!(!is_sync_managed_path("settings/pcs/.desktop.json"));
        assert!(!is_sync_managed_path("settings/local.json"));
        assert!(!is_sync_managed_path("settings/nested/prefs.toml"));
        assert!(!is_sync_managed_path("README.md"));
        assert!(!is_sync_managed_path(".cache/index.sqlite"));
        assert!(!is_sync_managed_path("notes/.gitattributes"));
        assert!(!is_sync_managed_path("_meta/.gitignore"));
        assert!(!is_sync_managed_path("notes/../settings/local.json"));
    }

    #[test]
    fn remote_url_and_ref_validation_block_unsafe_transports_and_embedded_tokens() {
        assert!(validate_remote_url_safety("https://github.com/example/notes.git").is_ok());
        assert!(validate_remote_url_safety("git@github.com:example/notes.git").is_ok());
        assert!(validate_remote_url_safety("ssh://git@github.com/example/notes.git").is_ok());
        assert!(validate_remote_url_safety("/tmp/local-bare-remote.git").is_ok());

        let embedded_https = [
            "https://",
            "fakeurltoken998877",
            "@github.com/example/notes.git",
        ]
        .concat();
        for unsafe_url in [
            "-oProxyCommand=evil",
            "ext::sh -c evil",
            "http://github.com/example/notes.git",
            "git://github.com/example/notes.git",
            r"\\attacker.example\share\notes.git",
            "//attacker.example/share/notes.git",
            "file://attacker.example/share/notes.git",
            embedded_https.as_str(),
        ] {
            assert!(
                validate_remote_url_safety(unsafe_url).is_err(),
                "expected unsafe git URL to be rejected: {unsafe_url}"
            );
        }

        assert!(is_valid_git_ref_component("origin"));
        assert!(is_valid_git_ref_component("feature/notes-sync"));
        assert!(!is_valid_git_ref_component("--upload-pack=evil"));
        assert!(!is_valid_git_ref_component("-u"));
        assert!(!is_valid_git_ref_component("bad..ref"));
    }

    #[test]
    fn redacts_tokens_and_url_credentials_in_git_errors() {
        let fake_pass = ["FakeGit", "Token998877"].concat();
        let fake_pat = ["ghp_", "0123456789abcdefghijklmnopqrstuvwxyz"].concat();
        let raw = format!(
            "fatal: unable to access 'https://user:{fake_pass}@github.com/org/repo.git/'\n\
             remote: invalid token {fake_pat}\n\
             normal diagnostic line"
        );
        let redacted = redact_git_message(&raw);
        assert!(!redacted.contains(&fake_pass));
        assert!(!redacted.contains(&fake_pat));
        assert!(redacted.contains("https://[REDACTED]@github.com/org/repo.git/"));
        assert!(redacted.contains("normal diagnostic line"));
    }

    #[test]
    fn parses_porcelain_z_paths_including_renames() {
        let raw = b" M notes/shared/a.md\0R  notes/shared/new.md\0notes/shared/old.md\0?? _meta/projects.yaml\0";
        let paths = parse_porcelain_z_paths(raw);
        assert_eq!(
            paths,
            vec![
                "_meta/projects.yaml",
                "notes/shared/a.md",
                "notes/shared/new.md",
                "notes/shared/old.md",
            ]
        );
    }
}
