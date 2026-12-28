use super::{
    BlockedNote, SYNC_ROOTS, SyncEngine, URL_CREDENTIALS_REGEX, is_sync_managed_path,
    parse_porcelain_z_paths,
};
use crate::SecondBrainError;
use crate::secrets::{ScanOptions, scan_text};
use std::collections::BTreeSet;
use std::process::Output;

impl SyncEngine {
    pub(super) fn git_show_stage(&self, stage: u8, relative_path: &str) -> Option<Vec<u8>> {
        let spec = format!(":{stage}:{relative_path}");
        let output = self.run_git(&["show", &spec]).ok()?;
        if output.status.success() {
            Some(output.stdout)
        } else {
            None
        }
    }

    pub(super) fn rev_parse(&self, reference: &str) -> Result<String, SecondBrainError> {
        let output = self.run_git_checked(&["rev-parse", reference])?;
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_string())
    }

    pub(super) fn list_diff_paths(
        &self,
        from: &str,
        to: &str,
    ) -> Result<Vec<String>, SecondBrainError> {
        let output = self.run_git_checked(&["diff", "--name-only", "-z", from, to])?;
        Ok(output
            .stdout
            .split(|&byte| byte == 0)
            .filter(|slice| !slice.is_empty())
            .map(|slice| String::from_utf8_lossy(slice).replace('\\', "/"))
            .collect())
    }

    pub(super) fn list_changed_sync_paths(&self) -> Result<Vec<String>, SecondBrainError> {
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

    pub(super) fn count_pending_changes(
        &self,
        branch: &str,
        blocked_notes: &[BlockedNote],
    ) -> usize {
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

    pub(super) fn current_conflict_paths(&self) -> Vec<String> {
        self.brain
            .list_conflicts()
            .unwrap_or_default()
            .into_iter()
            .map(|conflict| conflict.path)
            .collect()
    }

    pub(super) fn run_git(&self, args: &[&str]) -> Result<Output, SecondBrainError> {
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

    pub(super) fn run_git_checked(&self, args: &[&str]) -> Result<Output, SecondBrainError> {
        let output = self.run_git(args)?;
        if !output.status.success() {
            return Err(SecondBrainError::Sync(redact_git_message(&stderr_string(
                &output,
            ))));
        }
        Ok(output)
    }
}

pub(super) fn stderr_string(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    if stderr.is_empty() {
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    } else {
        stderr
    }
}

pub(super) fn is_non_fast_forward_error(message: &str) -> bool {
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
