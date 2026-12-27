use chrono::{DateTime, Utc};
use parking_lot::RwLock;
use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::process::Output;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use crate::SecondBrainError;
use crate::secrets::{ScanOptions, SecretFinding, scan_filename, scan_text};
use crate::storage::{
    atomic_write_file, parse_markdown_note, render_markdown_note, title_fallback_from_path,
};
use crate::SecondBrain;

const SYNC_ROOTS: &[&str] = &["notes", "_meta"];
static SYNC_CONFLICT_SEQUENCE: AtomicU64 = AtomicU64::new(0);

static URL_CREDENTIALS_REGEX: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i-u:[a-z][a-z0-9+.-]*://)([^/ \t\r\n@]+)@").ok()
});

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
        let repo_root = brain.root_dir().to_path_buf();
        if !repo_root.join(".git").exists() {
            return Err(SecondBrainError::Sync(format!(
                "Directory is not a Git repository: {}",
                repo_root.display()
            )));
        }

        let status = Arc::new(RwLock::new(SyncStatus::default()));
        let (command_sender, command_receiver) = mpsc::channel::<SyncCommand>();
        let stop_flag = Arc::new(AtomicBool::new(false));

        // Automatically trigger debounced commit+push on writes/appends/creates/moves.
        let notifier_sender = command_sender.clone();
        brain.set_sync_notifier(Some(Arc::new(move || {
            if let Err(error) = notifier_sender.send(SyncCommand::LocalChange) {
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
                    worker_status,
                    on_status,
                    command_receiver,
                    worker_stop,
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
    status: Arc<RwLock<SyncStatus>>,
    on_status: Option<SyncStatusCallback>,
}

fn run_sync_loop(
    brain: Arc<SecondBrain>,
    config: GitSyncConfig,
    status: Arc<RwLock<SyncStatus>>,
    on_status: Option<SyncStatusCallback>,
    command_receiver: mpsc::Receiver<SyncCommand>,
    stop_flag: Arc<AtomicBool>,
) {
    let engine = SyncEngine {
        brain,
        config: config.clone(),
        status,
        on_status,
    };

    let mut commit_due: Option<Instant> = None;
    let mut push_due: Option<Instant> = None;
    let mut offline_failures: u32 = 0;

    if config.initial_fetch {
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

        match command_receiver.recv_timeout(wait_duration) {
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
    let factor = 1u64.checked_shl((offline_failures - 1).min(5)).unwrap_or(32);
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

        // Step 1: Secret-check and commit safe changes in `notes/` and `_meta/` only.
        let commit_report = self.commit_safe_changes();
        let blocked_notes = commit_report.blocked_notes;
        let mut last_error = commit_report.error;

        // Step 2: Fetch from remote using existing PC Git credentials.
        let mut is_offline = false;
        let fetch_output = self.run_git(&["fetch", &self.config.remote_name]);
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

        // Step 3: Integrate remote changes losslessly (never touching `settings/`).
        if !is_offline
            && let Err(error) = self.integrate_remote(&branch, &blocked_notes)
        {
            last_error = Some(redact_git_message(&error.to_string()));
        }

        // Step 4: Push local commits if ahead of remote (or initial push to empty remote).
        if !is_offline && self.has_head() {
            let needs_push = self.commits_ahead_of_remote(&branch) > 0
                || !self.remote_branch_exists(&branch);
            if needs_push {
                let push_args = ["push", "-u", &self.config.remote_name, &branch];
                match self.run_git(&push_args) {
                    Ok(output) if output.status.success() => {}
                    Ok(output) => {
                        let message = redact_git_message(&stderr_string(&output));
                        if is_non_fast_forward_error(&message) {
                            // Remote advanced between fetch and push; fetch + integrate once more and retry push.
                            if let Ok(refetch) = self.run_git(&["fetch", &self.config.remote_name])
                                && refetch.status.success()
                                && self.integrate_remote(&branch, &blocked_notes).is_ok()
                                && let Ok(retry_push) = self.run_git(&push_args)
                                && retry_push.status.success()
                            {
                                // Recovered cleanly on retry.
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

        // Step 5: Keep FTS5 index synchronized with any pulled or conflict-backup notes.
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

    fn resolve_branch_name(&self) -> String {
        if let Some(branch) = self.config.branch_name.as_deref() {
            let trimmed = branch.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        if let Ok(output) = self.run_git(&["symbolic-ref", "--short", "HEAD"])
            && output.status.success()
        {
            let name = String::from_utf8_lossy(&output.stdout).trim().to_string();
            if !name.is_empty() {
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

            let absolute_path = self.repo_dir().join(&relative_path);
            if !absolute_path.exists() {
                // Deleted files are safe to stage and commit.
                safe_paths.push(relative_path);
                continue;
            }
            if !absolute_path.is_file() {
                continue;
            }

            let mut findings = scan_filename(&relative_path);
            if let Ok(bytes) = fs::read(&absolute_path) {
                match std::str::from_utf8(&bytes) {
                    Ok(text) => findings.extend(scan_text(
                        text,
                        ScanOptions {
                            allow_inline_override: true,
                        },
                    )),
                    Err(_) => findings.push(SecretFinding {
                        rule: "non_utf8_unscannable".to_string(),
                        description: "Non-UTF-8 file cannot be scanned for secrets".to_string(),
                        line: 0,
                        column: 0,
                    }),
                }
            } else {
                continue;
            }

            if !findings.is_empty() {
                // Ensure a blocked file is never left staged in the Git index.
                let unstage_result = if self.has_head() {
                    self.run_git(&["reset", "HEAD", "--", &relative_path])
                } else {
                    self.run_git(&["rm", "--cached", "--ignore-unmatch", "--", &relative_path])
                };
                if let Err(error) = unstage_result {
                    log::warn!("Failed to unstage secret-blocked note {relative_path}: {error}");
                }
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

        // Stage ONLY the verified safe paths inside `notes/` and `_meta/`.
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

        // Commit ONLY `safe_paths` so any staged changes in `settings/` or blocked files
        // are guaranteed to remain untouched.
        let commit_result = if self.has_head() {
            let mut commit_args: Vec<&str> = Vec::with_capacity(safe_paths.len() + 5);
            commit_args.push("commit");
            commit_args.push("--only");
            commit_args.push("-m");
            commit_args.push(&commit_message);
            commit_args.push("--");
            for path in &safe_paths {
                commit_args.push(path.as_str());
            }
            self.run_git(&commit_args)
        } else {
            // Initial unborn commit: unstage anything outside `safe_paths` first so `settings/` is never included.
            if let Err(error) = self.unstage_paths_outside_sync_roots() {
                log::warn!("Failed to unstage paths outside sync roots: {error}");
            }
            let mut commit_args: Vec<&str> = Vec::with_capacity(4);
            commit_args.push("commit");
            commit_args.push("-m");
            commit_args.push(&commit_message);
            self.run_git(&commit_args)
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

    fn unstage_paths_outside_sync_roots(&self) -> Result<(), SecondBrainError> {
        let output = self.run_git_checked(&["diff", "--cached", "--name-only", "-z"])?;
        let outside_paths: Vec<String> = output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|slice| !slice.is_empty())
            .map(|slice| String::from_utf8_lossy(slice).replace('\\', "/"))
            .filter(|path| !is_sync_managed_path(path))
            .collect();

        if outside_paths.is_empty() {
            return Ok(());
        }

        let mut args: Vec<&str> = vec!["rm", "--cached", "--ignore-unmatch", "--"];
        for path in &outside_paths {
            args.push(path.as_str());
        }
        if let Err(error) = self.run_git(&args) {
            log::warn!("Failed to unstage paths outside notes/_meta: {error}");
        }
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
            // Unborn local repo: adopt remote branch cleanly without touching untracked `settings/`.
            self.run_git_checked(&["checkout", "-B", branch, &remote_ref])?;
            return Ok(());
        }

        let head_sha = self.rev_parse("HEAD")?;
        let remote_sha = self.rev_parse(&remote_ref)?;
        if head_sha == remote_sha {
            return Ok(());
        }

        // Check if remote changes overlap any blocked local file; if so, preserve the
        // local file and avoid clobbering it during merge.
        if !blocked_notes.is_empty() {
            let incoming_files = self.list_diff_paths("HEAD", &remote_ref)?;
            let blocked_set: BTreeSet<&str> =
                blocked_notes.iter().map(|note| note.path.as_str()).collect();
            if incoming_files
                .iter()
                .any(|path| blocked_set.contains(path.as_str()))
            {
                return Ok(());
            }
        }

        // Check if remote changes would touch `settings/`; never allow sync to touch `settings/`.
        let incoming_files = self.list_diff_paths("HEAD", &remote_ref)?;
        let has_settings_in_remote = incoming_files
            .iter()
            .any(|path| path == "settings" || path.starts_with("settings/"));

        if !has_settings_in_remote {
            // Attempt fast-forward or clean 3-way merge.
            let merge_output = self.run_git(&["merge", "--no-edit", &remote_ref])?;
            if merge_output.status.success() {
                return Ok(());
            }

            // Merge reported conflicts: resolve every conflicted file losslessly
            // with zero merge markers and both versions preserved.
            if let Err(error) = self.resolve_merge_conflicts_losslessly() {
                if let Err(abort_error) = self.run_git(&["merge", "--abort"]) {
                    log::warn!("Failed to abort git merge after conflict error: {abort_error}");
                }
                return Err(error);
            }
            return Ok(());
        }

        // If remote somehow contains commits under `settings/`, merge `--no-commit`
        // and restore local `settings/` state before completing the commit.
        let merge_output = self.run_git(&["merge", "--no-commit", "--no-ff", &remote_ref])?;
        if !merge_output.status.success() {
            if let Err(error) = self.resolve_merge_conflicts_losslessly() {
                if let Err(abort_error) = self.run_git(&["merge", "--abort"]) {
                    log::warn!("Failed to abort git merge after conflict error: {abort_error}");
                }
                return Err(error);
            }
            return Ok(());
        }

        if let Err(error) = self.run_git(&["checkout", "HEAD", "--", "settings"]) {
            log::warn!("Failed to preserve local settings during merge: {error}");
        }
        self.run_git_checked(&["commit", "--no-edit"])?;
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
            let local_bytes = self.git_show_stage(2, relative_path);
            let remote_bytes = self.git_show_stage(3, relative_path);
            let absolute_path = self.repo_dir().join(relative_path);

            if !is_sync_managed_path(relative_path) {
                // Never delete or clobber local files outside `notes/` and `_meta/` (such as `settings/`).
                if let Some(bytes) = local_bytes {
                    if !absolute_path.exists() {
                        atomic_write_file(&absolute_path, &bytes)?;
                    }
                    self.run_git_checked(&["add", "--", relative_path])?;
                } else if let Err(error) = self.run_git(&[
                    "rm",
                    "--cached",
                    "--ignore-unmatch",
                    "--",
                    relative_path,
                ]) {
                    log::warn!("Failed to unstage unmerged non-sync path {relative_path}: {error}");
                }
                continue;
            }

            match (local_bytes, remote_bytes) {
                (Some(local), Some(remote)) => {
                    // Keep remote version cleanly at the original path (no merge markers).
                    atomic_write_file(&absolute_path, &remote)?;

                    // Save the complete competing local version alongside it as a conflict copy.
                    let conflict_relative =
                        self.write_conflict_copy(relative_path, &local)?;

                    self.run_git_checked(&["add", "--", relative_path, &conflict_relative])?;
                }
                (Some(local), None) => {
                    // Remote deleted while local modified: keep local so zero text is lost.
                    atomic_write_file(&absolute_path, &local)?;
                    self.run_git_checked(&["add", "--", relative_path])?;
                }
                (None, Some(remote)) => {
                    // Local deleted while remote modified: keep remote so zero text is lost.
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
            let stem = note_relative
                .strip_suffix(".md")
                .unwrap_or(note_relative);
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
        let blocked_set: BTreeSet<&str> =
            blocked_notes.iter().map(|note| note.path.as_str()).collect();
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
        let mut command = util::command::new_command("git");
        command
            .current_dir(self.repo_dir())
            .args(args)
            // Use the PC's existing Git credentials without ever hanging on interactive prompts.
            .env("GIT_TERMINAL_PROMPT", "0");

        smol::block_on(command.output()).map_err(|error| {
            SecondBrainError::Sync(format!("Failed to execute git: {error}"))
        })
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

fn is_sync_managed_path(relative_path: &str) -> bool {
    let normalized = relative_path.replace('\\', "/");
    if normalized == "settings" || normalized.starts_with("settings/") {
        return false;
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
    fn sync_path_filter_only_allows_notes_and_meta_never_settings() {
        assert!(is_sync_managed_path("notes/shared/notes/hello.md"));
        assert!(is_sync_managed_path("notes/projects/demo/project.md"));
        assert!(is_sync_managed_path("_meta/projects.yaml"));
        assert!(!is_sync_managed_path("settings/local.json"));
        assert!(!is_sync_managed_path("settings/nested/prefs.toml"));
        assert!(!is_sync_managed_path("README.md"));
        assert!(!is_sync_managed_path(".cache/index.sqlite"));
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
