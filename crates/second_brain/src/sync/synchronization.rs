use super::{
    BlockedNote, SyncEngine, SyncState, SyncStatus, is_non_fast_forward_error, redact_git_message,
    stderr_string,
};
use super::{
    validate_git_ref_component, validate_remote_url_safety, validation::is_valid_git_ref_component,
};
use crate::SecondBrainError;
use chrono::{DateTime, Utc};
use std::path::Path;
use std::time::SystemTime;

impl SyncEngine {
    pub(super) fn repo_dir(&self) -> &Path {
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

    pub(super) fn run_commit_step(&self) -> bool {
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

    pub(super) fn run_full_sync(&self) -> SyncStatus {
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

    pub(super) fn has_head(&self) -> bool {
        self.run_git(&["rev-parse", "--verify", "HEAD"])
            .is_ok_and(|output| output.status.success())
    }

    pub(super) fn remote_ref(&self, branch: &str) -> String {
        format!("{}/{branch}", self.config.remote_name)
    }

    pub(super) fn remote_branch_exists(&self, branch: &str) -> bool {
        let remote_ref = self.remote_ref(branch);
        self.run_git(&["rev-parse", "--verify", &remote_ref])
            .is_ok_and(|output| output.status.success())
    }

    pub(super) fn commits_ahead_of_remote(&self, branch: &str) -> usize {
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

fn now_rfc3339() -> String {
    let now: DateTime<Utc> = SystemTime::now().into();
    now.format("%Y-%m-%dT%H:%M:%SZ").to_string()
}

impl SyncEngine {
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
}
