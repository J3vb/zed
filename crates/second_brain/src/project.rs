use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use url::Url;

use crate::SecondBrainError;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProjectScope {
    Current,
    Shared,
    Project(String),
    All,
}

impl ProjectScope {
    pub fn parse(raw: &str) -> Result<Self, SecondBrainError> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("current") {
            return Ok(Self::Current);
        }
        if trimmed.eq_ignore_ascii_case("shared") {
            return Ok(Self::Shared);
        }
        if trimmed.eq_ignore_ascii_case("all") {
            return Ok(Self::All);
        }
        if let Some(slug) = trimmed.strip_prefix("project:") {
            validate_project_slug(slug)?;
            return Ok(Self::Project(slug.to_string()));
        }
        Err(SecondBrainError::InvalidScope(trimmed.to_string()))
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectsRegistryFile {
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectConfigEntry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ProjectConfigEntry {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub remotes: Vec<String>,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectInfo {
    pub slug: String,
    pub name: String,
    pub summary: Option<String>,
    pub remotes: Vec<String>,
    pub aliases: Vec<String>,
    pub note_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolutionSource {
    Explicit,
    GitRemote,
    LocalOverride,
    WorkspaceMarkerFile,
    Unresolved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProjectResolution {
    pub project: Option<String>,
    pub source: ResolutionSource,
    pub matched_remote: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedGitRemote {
    pub name: String,
    pub normalized_url: String,
}

#[derive(Debug, Deserialize)]
struct WorkspaceMarkerFile {
    project: String,
}

pub fn validate_project_slug(slug: &str) -> Result<(), SecondBrainError> {
    if slug.is_empty() || slug.len() > 64 {
        return Err(SecondBrainError::InvalidProjectSlug(slug.to_string()));
    }
    if slug == "shared" || slug == "." || slug == ".." {
        return Err(SecondBrainError::InvalidProjectSlug(slug.to_string()));
    }
    let mut chars = slug.chars();
    let Some(first) = chars.next() else {
        return Err(SecondBrainError::InvalidProjectSlug(slug.to_string()));
    };
    if !first.is_ascii_lowercase() && !first.is_ascii_digit() {
        return Err(SecondBrainError::InvalidProjectSlug(slug.to_string()));
    }
    if !chars.all(|character| {
        character.is_ascii_lowercase()
            || character.is_ascii_digit()
            || character == '-'
            || character == '_'
    }) {
        return Err(SecondBrainError::InvalidProjectSlug(slug.to_string()));
    }
    Ok(())
}

pub(crate) const MAX_CONFIG_FILE_BYTES: u64 = 256 * 1024;

fn is_verbatim_local_drive_text(bytes: &[u8]) -> bool {
    let is_separator = |byte: u8| byte == b'\\' || byte == b'/';
    bytes.len() >= 6
        && is_separator(bytes[0])
        && is_separator(bytes[1])
        && bytes[2] == b'?'
        && is_separator(bytes[3])
        && bytes[4].is_ascii_alphabetic()
        && bytes[5] == b':'
        && (bytes.len() == 6 || is_separator(bytes[6]))
}

pub(crate) fn is_unc_path(path: &Path) -> bool {
    if path.components().any(|component| {
        matches!(
            component,
            std::path::Component::Prefix(prefix)
                if matches!(
                    prefix.kind(),
                    std::path::Prefix::UNC(..)
                        | std::path::Prefix::VerbatimUNC(..)
                        | std::path::Prefix::DeviceNS(..)
                )
        )
    }) {
        return true;
    }

    let text = path.to_string_lossy();
    let bytes = text.as_bytes();
    let is_separator = |byte: u8| byte == b'\\' || byte == b'/';
    if bytes.len() >= 2 && is_separator(bytes[0]) && is_separator(bytes[1]) {
        return !is_verbatim_local_drive_text(bytes);
    }

    false
}

fn read_regular_text_bounded(path: &Path) -> Result<Option<String>, SecondBrainError> {
    use std::io::Read as _;

    if is_unc_path(path) {
        return Ok(None);
    }
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(SecondBrainError::Io {
                path: path.to_path_buf(),
                source: error,
            });
        }
    };
    if metadata.file_type().is_symlink() || !metadata.file_type().is_file() {
        return Ok(None);
    }
    if metadata.len() > MAX_CONFIG_FILE_BYTES {
        return Err(SecondBrainError::InvalidConfig(format!(
            "Configuration file exceeds {} KiB: {}",
            MAX_CONFIG_FILE_BYTES / 1024,
            path.display()
        )));
    }
    let file = fs::File::open(path).map_err(|source| SecondBrainError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut content = String::new();
    file.take(MAX_CONFIG_FILE_BYTES + 1)
        .read_to_string(&mut content)
        .map_err(|source| SecondBrainError::Io {
            path: path.to_path_buf(),
            source,
        })?;
    if content.len() as u64 > MAX_CONFIG_FILE_BYTES {
        return Err(SecondBrainError::InvalidConfig(format!(
            "Configuration file exceeds {} KiB: {}",
            MAX_CONFIG_FILE_BYTES / 1024,
            path.display()
        )));
    }
    Ok(Some(content))
}

pub fn load_projects_registry(root_dir: &Path) -> Result<ProjectsRegistryFile, SecondBrainError> {
    let meta_dir = root_dir.join("_meta");
    if let Ok(meta_metadata) = fs::symlink_metadata(&meta_dir)
        && meta_metadata.file_type().is_symlink()
    {
        return Err(SecondBrainError::PathOutsideNotesDir("_meta".to_string()));
    }
    let registry_path = meta_dir.join("projects.yaml");
    if let Ok(registry_metadata) = fs::symlink_metadata(&registry_path)
        && registry_metadata.file_type().is_symlink()
    {
        return Err(SecondBrainError::PathOutsideNotesDir(
            "_meta/projects.yaml".to_string(),
        ));
    }
    let Some(content) = read_regular_text_bounded(&registry_path)? else {
        return Ok(ProjectsRegistryFile::default());
    };
    let parsed: ProjectsRegistryFile =
        serde_yaml::from_str(&content).map_err(|error| SecondBrainError::RegistryParse {
            path: registry_path,
            message: error.to_string(),
        })?;

    for slug in parsed.projects.keys() {
        validate_project_slug(slug)?;
    }

    Ok(parsed)
}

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

pub fn resolve_project_for_workspace(
    root_dir: &Path,
    workspace_dir: &Path,
    local_overrides: &BTreeMap<PathBuf, String>,
) -> Result<ProjectResolution, SecondBrainError> {
    let registry = load_projects_registry(root_dir)?;

    let detected_remotes = detect_git_remotes(workspace_dir)?;
    for detected in &detected_remotes {
        for (slug, entry) in &registry.projects {
            let matches_remote = entry.remotes.iter().any(|configured| {
                normalize_git_remote(configured).as_deref()
                    == Some(detected.normalized_url.as_str())
            });
            if matches_remote {
                return Ok(ProjectResolution {
                    project: Some(slug.clone()),
                    source: ResolutionSource::GitRemote,
                    matched_remote: Some(detected.normalized_url.clone()),
                });
            }
        }
    }

    if let Some(slug) = match_local_override(workspace_dir, local_overrides)? {
        return Ok(ProjectResolution {
            project: Some(slug),
            source: ResolutionSource::LocalOverride,
            matched_remote: None,
        });
    }

    if let Some(slug) = read_workspace_marker_file(workspace_dir)? {
        return Ok(ProjectResolution {
            project: Some(slug),
            source: ResolutionSource::WorkspaceMarkerFile,
            matched_remote: None,
        });
    }

    Ok(ProjectResolution {
        project: None,
        source: ResolutionSource::Unresolved,
        matched_remote: detected_remotes
            .into_iter()
            .next()
            .map(|remote| remote.normalized_url),
    })
}

fn match_local_override(
    workspace_dir: &Path,
    local_overrides: &BTreeMap<PathBuf, String>,
) -> Result<Option<String>, SecondBrainError> {
    if local_overrides.is_empty() {
        return Ok(None);
    }

    let canonical_workspace =
        dunce::canonicalize(workspace_dir).unwrap_or_else(|_| workspace_dir.to_path_buf());
    let mut best_match: Option<(usize, String)> = None;

    for (configured_path, slug) in local_overrides {
        let canonical_configured =
            dunce::canonicalize(configured_path).unwrap_or_else(|_| configured_path.clone());
        if canonical_workspace.starts_with(&canonical_configured) {
            validate_project_slug(slug)?;
            let depth = canonical_configured.components().count();
            if best_match
                .as_ref()
                .is_none_or(|(best_depth, _)| depth > *best_depth)
            {
                best_match = Some((depth, slug.clone()));
            }
        }
    }

    Ok(best_match.map(|(_, slug)| slug))
}

fn read_workspace_marker_file(workspace_dir: &Path) -> Result<Option<String>, SecondBrainError> {
    if is_unc_path(workspace_dir) {
        return Ok(None);
    }
    let mut current = if workspace_dir.is_file() {
        workspace_dir.parent().map(Path::to_path_buf)
    } else {
        Some(workspace_dir.to_path_buf())
    };

    while let Some(directory) = current {
        if is_unc_path(&directory) {
            return Ok(None);
        }
        let marker_path = directory.join(".second-brain.json");
        if let Some(content) = read_regular_text_bounded(&marker_path)? {
            let parsed: WorkspaceMarkerFile = serde_json::from_str(&content).map_err(|error| {
                SecondBrainError::RegistryParse {
                    path: marker_path,
                    message: error.to_string(),
                }
            })?;
            validate_project_slug(&parsed.project)?;
            return Ok(Some(parsed.project));
        }
        if directory.join(".git").exists() {
            break;
        }
        current = directory.parent().map(Path::to_path_buf);
    }

    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn normalizes_all_git_remote_formats_without_credentials() {
        assert_eq!(
            normalize_git_remote("https://github.com/Owner/My-Repo.git").as_deref(),
            Some("github.com/owner/my-repo")
        );
        assert_eq!(
            normalize_git_remote("https://user:supersecret@github.com/Owner/My-Repo.git")
                .as_deref(),
            Some("github.com/owner/my-repo")
        );
        assert_eq!(
            normalize_git_remote("git@github.com:Owner/My-Repo.git").as_deref(),
            Some("github.com/owner/my-repo")
        );
        assert_eq!(
            normalize_git_remote("ssh://git@gitlab.example.com:2222/Team/Sub/App.git").as_deref(),
            Some("gitlab.example.com/team/sub/app")
        );
        assert_eq!(
            normalize_git_remote("github.com/Owner/My-Repo/").as_deref(),
            Some("github.com/owner/my-repo")
        );
    }

    #[test]
    fn resolves_project_from_regular_git_repo_and_worktree() {
        let brain_dir = TempDir::new().expect("temp brain dir");
        fs::create_dir_all(brain_dir.path().join("_meta")).expect("create _meta");
        fs::write(
            brain_dir.path().join("_meta").join("projects.yaml"),
            "projects:\n  demo-app:\n    name: Demo App\n    remotes:\n      - github.com/acme/demo-app\n",
        )
        .expect("write projects.yaml");

        // Regular repo with nested subdirectory
        let repo_dir = TempDir::new().expect("temp repo dir");
        fs::create_dir_all(repo_dir.path().join(".git")).expect("create .git");
        fs::write(
            repo_dir.path().join(".git").join("config"),
            "[remote \"origin\"]\n\turl = git@github.com:Acme/Demo-App.git\n",
        )
        .expect("write git config");
        let nested_subdir = repo_dir.path().join("src").join("nested");
        fs::create_dir_all(&nested_subdir).expect("create nested dir");

        let resolution =
            resolve_project_for_workspace(brain_dir.path(), &nested_subdir, &BTreeMap::new())
                .expect("resolve project");
        assert_eq!(resolution.project.as_deref(), Some("demo-app"));
        assert_eq!(resolution.source, ResolutionSource::GitRemote);
        assert_eq!(
            resolution.matched_remote.as_deref(),
            Some("github.com/acme/demo-app")
        );

        // Git worktree pointing to main repo's commondir
        let worktree_git_dir = repo_dir.path().join(".git").join("worktrees").join("wt1");
        fs::create_dir_all(&worktree_git_dir).expect("create worktree gitdir");
        fs::write(worktree_git_dir.join("commondir"), "../..\n").expect("write commondir");

        let worktree_dir = TempDir::new().expect("temp worktree dir");
        fs::write(
            worktree_dir.path().join(".git"),
            format!("gitdir: {}\n", worktree_git_dir.display()),
        )
        .expect("write .git file");

        let worktree_resolution =
            resolve_project_for_workspace(brain_dir.path(), worktree_dir.path(), &BTreeMap::new())
                .expect("resolve worktree project");
        assert_eq!(worktree_resolution.project.as_deref(), Some("demo-app"));
        assert_eq!(worktree_resolution.source, ResolutionSource::GitRemote);
    }

    #[test]
    fn validates_slugs_strictly() {
        assert!(validate_project_slug("my-app_1").is_ok());
        assert!(validate_project_slug("shared").is_err());
        assert!(validate_project_slug("../escape").is_err());
        assert!(validate_project_slug("UpperCase").is_err());
        assert!(validate_project_slug("").is_err());
    }

    #[test]
    fn distinguishes_extended_local_windows_drive_paths_from_unc_paths() {
        for local_path in [
            "/home/user/projects/example",
            r"C:\projects\example",
            r"\\?\C:\projects\example",
            r"\\?\d:\workspace\repo",
            r"\\?\C:",
            "//?/C:/projects/example",
        ] {
            assert!(
                !is_unc_path(Path::new(local_path)),
                "expected local path to be allowed: {local_path}"
            );
        }

        for unc_or_device_path in [
            r"\\attacker.example\share\repo",
            "//attacker.example/share/repo",
            r"/\attacker.example\share\repo",
            r"\/attacker.example/share/repo",
            r"\\\attacker.example\share\repo",
            "///attacker.example/share/repo",
            r"\\?\UNC\attacker.example\share\repo",
            r"\\?\unc\attacker.example\share\repo",
            "//?/UNC/attacker.example/share/repo",
            r"\\.\UNC\attacker.example\share\repo",
            r"\\.\pipe\named-pipe",
            r"\\?\C:relative_not_drive_root",
        ] {
            assert!(
                is_unc_path(Path::new(unc_or_device_path)),
                "expected UNC or device path to be rejected: {unc_or_device_path}"
            );
        }
    }
}
