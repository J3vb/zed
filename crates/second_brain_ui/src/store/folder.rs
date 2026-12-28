use anyhow::{Result, anyhow};
use std::path::{Path, PathBuf};

fn canonicalize_with_missing_tail(path: &Path) -> PathBuf {
    let mut missing_segments = Vec::new();
    let mut current = path;
    while !current.exists() {
        let Some(name) = current.file_name() else {
            break;
        };
        missing_segments.push(name.to_os_string());
        let Some(parent) = current.parent() else {
            break;
        };
        current = parent;
    }
    let mut resolved = std::fs::canonicalize(current).unwrap_or_else(|_| current.to_path_buf());
    for segment in missing_segments.into_iter().rev() {
        resolved.push(segment);
    }
    resolved
}

/// Notes inside the repository of a code project could end up on GitHub with it.
pub(super) fn check_not_inside_repository(folder: &Path) -> Result<()> {
    let resolved = canonicalize_with_missing_tail(folder);
    if resolved.parent().is_none() {
        return Err(anyhow!(
            "cannot use a filesystem root directory as the Second Brain notes folder"
        ));
    }
    let canonical_home = std::fs::canonicalize(paths::home_dir())
        .unwrap_or_else(|_| paths::home_dir().to_path_buf());
    if canonical_home == resolved {
        return Err(anyhow!(
            "choose a dedicated subfolder inside your home directory for Second Brain notes"
        ));
    }
    let repository = resolved
        .ancestors()
        .skip(1)
        .find(|ancestor| ancestor.join(".git").exists());
    if let Some(repository) = repository {
        return Err(anyhow!(
            "this folder is inside the Git project {}. Choose a folder outside your code projects, \
             so that your notes are never published with the code",
            repository.display()
        ));
    }
    if resolved.join(".git").exists()
        && !resolved.join("notes").is_dir()
        && !resolved.join("_meta").is_dir()
    {
        const CODE_PROJECT_MARKERS: &[&str] = &[
            "Cargo.toml",
            "package.json",
            "pyproject.toml",
            "go.mod",
            "pom.xml",
            "CMakeLists.txt",
            "src",
        ];
        if CODE_PROJECT_MARKERS
            .iter()
            .any(|marker| resolved.join(marker).exists())
        {
            return Err(anyhow!(
                "this folder looks like a code repository ({}). Choose a dedicated notes folder \
                 so your notes are never pushed to a code project's Git remote",
                resolved.display()
            ));
        }
    }
    Ok(())
}
