use super::validation::{has_safe_relative_components, has_symlink_component};
use super::{BlockedNote, SyncEngine, redact_git_message, stderr_string};
use crate::SecondBrainError;
use crate::secrets::{ScanOptions, SecretFinding, scan_filename, scan_text};
use crate::storage::read_bounded_note_bytes;
use std::collections::BTreeSet;
use std::fs;

impl SyncEngine {
    pub(super) fn commit_safe_changes(&self) -> CommitStepReport {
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
}

#[derive(Default)]
pub(super) struct CommitStepReport {
    pub(super) created_commit: bool,
    pub(super) blocked_notes: Vec<BlockedNote>,
    pub(super) error: Option<String>,
}

pub(super) fn is_sync_managed_path(relative_path: &str) -> bool {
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
    normalized.starts_with("notes/") || normalized.starts_with("_meta/")
}

pub(super) fn project_from_note_relative(note_relative: &str) -> Option<&str> {
    let rest = note_relative.strip_prefix("projects/")?;
    rest.split_once('/').map(|(slug, _)| slug)
}

pub(super) fn parse_porcelain_z_paths(raw: &[u8]) -> Vec<String> {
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

impl SyncEngine {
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
}
