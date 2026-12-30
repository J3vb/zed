use std::fs;
use std::path::Path;

use crate::project::{normalize_git_remote, validate_project_slug};
use crate::storage::atomic_write_file;
use crate::{ProjectInfo, SecondBrain, SecondBrainError};

const REGISTRY_LOCK: &str = "_meta/projects.yaml";
const MAX_SLUG_LENGTH: usize = 64;

/// The project that belongs to a folder on this PC. It can be one that has no
/// notes yet, so that opening a page or searching never creates anything.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceProject {
    pub slug: String,
    pub name: String,
    pub remote: Option<String>,
    pub exists: bool,
}

impl SecondBrain {
    pub fn workspace_project(
        &self,
        workspace_dir: &Path,
    ) -> Result<Option<WorkspaceProject>, SecondBrainError> {
        let resolution = self.resolve_project(workspace_dir)?;
        let projects = self.list_projects()?;

        if let Some(slug) = resolution.project {
            let known = projects.iter().find(|project| project.slug == slug);
            return Ok(Some(WorkspaceProject {
                name: known.map_or_else(|| slug.clone(), |project| project.name.clone()),
                exists: known.is_some(),
                remote: resolution.matched_remote,
                slug,
            }));
        }

        let remote = resolution.matched_remote;
        let name = match &remote {
            Some(remote) => remote.rsplit('/').next().map(str::to_string),
            None => workspace_dir
                .file_name()
                .map(|name| name.to_string_lossy().into_owned()),
        };
        let Some(name) = name else {
            return Ok(None);
        };

        // Two repositories can share a name, so fall back to `owner-repo`.
        let full_name = remote
            .as_ref()
            .and_then(|remote| remote.split_once('/').map(|(_, path)| path.to_string()));
        for candidate in [Some(name.clone()), full_name].into_iter().flatten() {
            let Some(slug) = slugify(&candidate) else {
                continue;
            };
            let known = projects.iter().find(|project| project.slug == slug);
            if known.is_none_or(|project| project.remotes.is_empty()) {
                return Ok(Some(WorkspaceProject {
                    name: known.map_or(name, |project| project.name.clone()),
                    exists: known.is_some(),
                    remote,
                    slug,
                }));
            }
        }
        Ok(None)
    }

    /// Creates the project when needed, and records its Git remote so that the
    /// same repository is recognized on every PC.
    pub fn connect_workspace_project(
        &self,
        project: &WorkspaceProject,
    ) -> Result<ProjectInfo, SecondBrainError> {
        let info = self.ensure_project(&project.slug, Some(&project.name))?;
        let Some(remote) = &project.remote else {
            return Ok(info);
        };
        let already_known = info
            .remotes
            .iter()
            .any(|known| normalize_git_remote(known).as_deref() == Some(remote.as_str()));
        if already_known {
            return Ok(info);
        }
        self.add_project_remote(&project.slug, &project.name, remote)?;
        self.ensure_project(&project.slug, Some(&project.name))
    }

    fn add_project_remote(
        &self,
        slug: &str,
        name: &str,
        remote: &str,
    ) -> Result<(), SecondBrainError> {
        use serde_yaml::{Mapping, Value};

        let _lock = self.lock_manager.acquire(REGISTRY_LOCK)?;
        let meta_dir = self.root_dir.join("_meta");
        if let Ok(meta_metadata) = fs::symlink_metadata(&meta_dir)
            && meta_metadata.file_type().is_symlink()
        {
            return Err(SecondBrainError::PathOutsideNotesDir("_meta".to_string()));
        }
        let path = meta_dir.join("projects.yaml");
        let parse_error = |message: String| SecondBrainError::RegistryParse {
            path: path.clone(),
            message,
        };

        // Edited as plain YAML, so that fields this version does not know survive.
        let mut registry = match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                return Err(SecondBrainError::PathOutsideNotesDir(
                    REGISTRY_LOCK.to_string(),
                ));
            }
            Ok(metadata) if metadata.is_file() => {
                if metadata.len() > crate::project::MAX_CONFIG_FILE_BYTES {
                    return Err(parse_error(
                        "projects.yaml exceeds maximum supported size".to_string(),
                    ));
                }
                let content = fs::read_to_string(&path).map_err(|source| SecondBrainError::Io {
                    path: path.clone(),
                    source,
                })?;
                serde_yaml::from_str::<Value>(&content)
                    .map_err(|error| parse_error(error.to_string()))?
            }
            _ => Value::Null,
        };
        if registry.is_null() {
            registry = Value::Mapping(Mapping::new());
        }

        let mut entry = &mut registry;
        for key in ["projects", slug] {
            let mapping = entry
                .as_mapping_mut()
                .ok_or_else(|| parse_error(format!("`{key}` is not inside a mapping")))?;
            entry = mapping
                .entry(Value::from(key))
                .or_insert_with(|| Value::Mapping(Mapping::new()));
            if entry.is_null() {
                *entry = Value::Mapping(Mapping::new());
            }
        }
        let entry = entry
            .as_mapping_mut()
            .ok_or_else(|| parse_error(format!("project `{slug}` is not a mapping")))?;
        entry
            .entry(Value::from("name"))
            .or_insert_with(|| Value::from(name));
        let remotes = entry
            .entry(Value::from("remotes"))
            .or_insert_with(|| Value::Sequence(Vec::new()));
        remotes
            .as_sequence_mut()
            .ok_or_else(|| parse_error(format!("`remotes` of `{slug}` is not a list")))?
            .push(Value::from(remote));

        let content =
            serde_yaml::to_string(&registry).map_err(|error| parse_error(error.to_string()))?;
        if content.len() as u64 > crate::project::MAX_CONFIG_FILE_BYTES {
            return Err(parse_error(
                "projects.yaml exceeds maximum supported size".to_string(),
            ));
        }
        let findings = crate::secrets::scan_text(
            &content,
            crate::secrets::ScanOptions {
                allow_inline_override: false,
            },
        );
        if !findings.is_empty() {
            return Err(SecondBrainError::SecretDetected { findings });
        }
        atomic_write_file(&path, content.as_bytes())
    }
}

pub fn slugify(name: &str) -> Option<String> {
    let mut slug = String::new();
    for character in name.chars() {
        if character.is_ascii_alphanumeric() || character == '_' {
            slug.push(character.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
        if slug.len() == MAX_SLUG_LENGTH {
            break;
        }
    }
    let slug = slug.trim_matches(['-', '_']).to_string();
    validate_project_slug(&slug).is_ok().then_some(slug)
}

/// Agents pass the name people use, such as `Rustle`, where a slug is expected.
/// Anything that looks like a path is refused instead of being cleaned up.
pub fn project_slug_from_name(name: &str) -> Result<String, SecondBrainError> {
    let name = name.trim();
    let looks_like_path = name.starts_with('.')
        || name
            .chars()
            .any(|character| matches!(character, '/' | '\\' | ':') || character.is_control());
    if looks_like_path || name.len() > MAX_SLUG_LENGTH {
        return Err(SecondBrainError::InvalidProjectSlug(name.to_string()));
    }
    slugify(name).ok_or_else(|| SecondBrainError::InvalidProjectSlug(name.to_string()))
}

/// Turns `projects/Rustle/notes/a.md` into `projects/rustle/notes/a.md`. Other
/// paths are returned unchanged, so that path validation reports what is wrong.
pub(crate) fn with_project_slug(path: &str) -> String {
    let normalized = path.trim().replace('\\', "/");
    if let Some((name, file)) = normalized
        .strip_prefix("projects/")
        .and_then(|rest| rest.split_once('/'))
        && let Ok(slug) = project_slug_from_name(name)
    {
        return format!("projects/{slug}/{file}");
    }
    path.to_string()
}
