use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

use super::{DetectedGitRemote, is_unc_path, read_regular_text_bounded};
use crate::SecondBrainError;

/// Normalizes a git remote URL to `host/owner/repo` (lowercase, no `.git`
/// suffix, no credentials, no query or fragment).
pub fn normalize_git_remote(raw_url: &str) -> Option<String> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let (host, path) = if trimmed.contains("://") {
        let parsed = Url::parse(trimmed).ok()?;
        let host = parsed.host_str()?.to_ascii_lowercase();
        let path = parsed.path().trim_matches('/').to_string();
        (host, path)
    } else if let Some((left, right)) = trimmed.split_once(':') {
        // Reject Windows drive-letter local paths such as `D:\repos\foo.git` or `C:/repos/foo.git`.
        if left.len() == 1
            && left.bytes().all(|byte| byte.is_ascii_alphabetic())
            && (right.starts_with('\\') || right.starts_with('/'))
        {
            return None;
        }
        // SCP-like syntax: git@github.com:owner/repo.git
        let host_part = left.rsplit_once('@').map_or(left, |(_, host)| host).trim();
        if host_part.is_empty() || host_part.contains('/') || host_part.contains('\\') {
            return None;
        }
        let host = host_part.to_ascii_lowercase();
        let path = right.trim_matches('/').to_string();
        (host, path)
    } else {
        // Already normalized form: github.com/owner/repo
        let cleaned = trimmed.trim_matches('/');
        let (host_part, path_part) = cleaned.split_once('/')?;
        let host = host_part
            .rsplit_once('@')
            .map_or(host_part, |(_, host)| host)
            .to_ascii_lowercase();
        (host, path_part.trim_matches('/').to_string())
    };

    if host.is_empty() || path.is_empty() {
        return None;
    }

    let normalized_path = path
        .strip_suffix(".git")
        .unwrap_or(&path)
        .trim_matches('/')
        .to_ascii_lowercase();

    if normalized_path.is_empty() {
        return None;
    }

    Some(format!("{host}/{normalized_path}"))
}

/// Finds the git repository containing `workspace_dir` (supporting both standard
/// `.git/` directories and `.git` worktree files) and extracts normalized remotes,
/// with `origin` prioritized first.
pub fn detect_git_remotes(
    workspace_dir: &Path,
) -> Result<Vec<DetectedGitRemote>, SecondBrainError> {
    if is_unc_path(workspace_dir) {
        return Ok(Vec::new());
    }
    let Some((git_dir, common_dir)) = find_git_dirs(workspace_dir)? else {
        return Ok(Vec::new());
    };

    let mut config_paths = Vec::new();
    let common_config = common_dir.join("config");
    config_paths.push(common_config.clone());
    let local_config = git_dir.join("config");
    if local_config != common_config {
        config_paths.push(local_config);
    }

    let mut remotes_by_name: BTreeMap<String, String> = BTreeMap::new();
    for config_path in config_paths {
        let Some(content) = read_regular_text_bounded(&config_path)? else {
            continue;
        };
        for (name, url) in parse_git_config_remotes(&content) {
            if let Some(normalized) = normalize_git_remote(&url) {
                remotes_by_name.insert(name, normalized);
            }
        }
    }

    let mut result = Vec::with_capacity(remotes_by_name.len());
    if let Some(origin_url) = remotes_by_name.remove("origin") {
        result.push(DetectedGitRemote {
            name: "origin".to_string(),
            normalized_url: origin_url,
        });
    }
    for (name, normalized_url) in remotes_by_name {
        result.push(DetectedGitRemote {
            name,
            normalized_url,
        });
    }

    Ok(result)
}

fn find_git_dirs(start_dir: &Path) -> Result<Option<(PathBuf, PathBuf)>, SecondBrainError> {
    let mut current = if start_dir.is_file() {
        start_dir.parent().map(Path::to_path_buf)
    } else {
        Some(start_dir.to_path_buf())
    };

    while let Some(directory) = current {
        if is_unc_path(&directory) {
            return Ok(None);
        }
        let dot_git = directory.join(".git");
        if let Ok(metadata) = fs::symlink_metadata(&dot_git) {
            if metadata.file_type().is_symlink() {
                return Ok(None);
            }
            if metadata.file_type().is_dir() {
                return Ok(Some((dot_git.clone(), dot_git)));
            }
            if metadata.file_type().is_file()
                && let Some(content) = read_regular_text_bounded(&dot_git)?
                && let Some(git_dir_value) = content
                    .lines()
                    .find_map(|line| line.trim().strip_prefix("gitdir:"))
            {
                let raw_git_dir = PathBuf::from(git_dir_value.trim());
                if is_unc_path(&raw_git_dir) {
                    return Ok(None);
                }
                let resolved_git_dir = if raw_git_dir.is_absolute() {
                    raw_git_dir
                } else {
                    directory.join(raw_git_dir)
                };
                if is_unc_path(&resolved_git_dir) {
                    return Ok(None);
                }

                let common_dir = resolve_worktree_common_dir(&resolved_git_dir)?;
                if is_unc_path(&common_dir) {
                    return Ok(None);
                }
                return Ok(Some((resolved_git_dir, common_dir)));
            }
        }
        current = directory.parent().map(Path::to_path_buf);
    }

    Ok(None)
}

fn resolve_worktree_common_dir(git_dir: &Path) -> Result<PathBuf, SecondBrainError> {
    let commondir_file = git_dir.join("commondir");
    let Some(content) = read_regular_text_bounded(&commondir_file)? else {
        return Ok(git_dir.to_path_buf());
    };
    let trimmed = content.trim();
    if trimmed.is_empty() {
        return Ok(git_dir.to_path_buf());
    }
    let relative_or_abs = PathBuf::from(trimmed);
    if is_unc_path(&relative_or_abs) {
        return Ok(git_dir.to_path_buf());
    }
    if relative_or_abs.is_absolute() {
        Ok(relative_or_abs)
    } else {
        Ok(git_dir.join(relative_or_abs))
    }
}

fn parse_git_config_remotes(config_content: &str) -> Vec<(String, String)> {
    let mut remotes = Vec::new();
    let mut current_remote: Option<String> = None;

    for raw_line in config_content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = &line[1..line.len() - 1].trim();
            current_remote = parse_remote_section_header(inner);
            continue;
        }
        if let Some(remote_name) = current_remote.as_ref()
            && let Some((key, value)) = line.split_once('=')
            && key.trim().eq_ignore_ascii_case("url")
        {
            let cleaned_value = value
                .split(['#', ';'])
                .next()
                .unwrap_or(value)
                .trim()
                .trim_matches('"');
            if !cleaned_value.is_empty() {
                remotes.push((remote_name.clone(), cleaned_value.to_string()));
            }
        }
    }

    remotes
}

fn parse_remote_section_header(header: &str) -> Option<String> {
    let mut parts = header.splitn(2, char::is_whitespace);
    let section = parts.next()?;
    if !section.eq_ignore_ascii_case("remote") {
        return None;
    }
    let rest = parts.next()?.trim();
    let unquoted = rest.strip_prefix('"')?.strip_suffix('"')?;
    if unquoted.is_empty() {
        None
    } else {
        Some(unquoted.to_string())
    }
}
