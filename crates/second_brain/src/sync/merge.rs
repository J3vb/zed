use super::validation::{has_safe_relative_components, has_symlink_component};
use super::{
    BlockedNote, SYNC_CONFLICT_SEQUENCE, SyncEngine, is_sync_managed_path,
    project_from_note_relative,
};
use crate::SecondBrainError;
use crate::storage::{
    atomic_write_file, parse_markdown_note, render_markdown_note, title_fallback_from_path,
};
use chrono::{DateTime, Utc};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::SystemTime;

impl SyncEngine {
    pub(super) fn integrate_remote(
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
        let has_settings_in_remote = incoming_files
            .iter()
            .any(|path| path == "settings" || path.starts_with("settings/"));

        if !has_settings_in_remote {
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

        if let Err(error) = self.run_git(&["checkout", "HEAD", "--", "settings"]) {
            log::warn!("Failed to preserve local settings during merge: {error}");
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
                    if fs::symlink_metadata(&absolute_path).is_err() {
                        atomic_write_file(&absolute_path, &bytes)?;
                    }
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
}
