mod commit;
mod git;
mod merge;
mod synchronization;
mod validation;
use commit::{is_sync_managed_path, parse_porcelain_z_paths, project_from_note_relative};
pub(crate) use git::*;
use validation::validate_git_ref_component;
pub(crate) use validation::validate_remote_url_safety;

use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crate::SecondBrain;
use crate::SecondBrainError;
use crate::secrets::SecretFinding;
use crate::storage::create_private_dir_all;

const SYNC_ROOTS: &[&str] = &["notes", "_meta"];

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

mod gate;
pub use gate::GitSyncGate;

enum SyncCommand {
    LocalChange,
    SyncNow(mpsc::Sender<Result<SyncStatus, SecondBrainError>>),
    Shutdown,
}

/// Serialized Git sync coordinator for a `SecondBrain` repository.
/// Runs all git operations strictly one at a time on a dedicated background
/// thread, syncing only `notes/` and `_meta/` while leaving `settings/` untouched.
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

#[cfg(test)]
mod tests;
