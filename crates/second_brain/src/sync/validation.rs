use crate::SecondBrainError;
use std::fs;
use std::path::{Component, Path};

pub(super) fn is_valid_git_ref_component(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 128
        || value.starts_with('-')
        || value.starts_with('.')
        || value.starts_with('/')
        || value.ends_with('/')
        || value.ends_with('.')
        || value.ends_with(".lock")
        || value.contains("..")
        || value.contains("//")
        || value.contains("@{")
    {
        return false;
    }
    !value.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '\\' | ':' | '?' | '*' | '[' | '~' | '^')
    })
}

pub(super) fn validate_git_ref_component(value: &str, label: &str) -> Result<(), SecondBrainError> {
    if is_valid_git_ref_component(value) {
        Ok(())
    } else {
        Err(SecondBrainError::Sync(format!(
            "Invalid Git {label}: {value}"
        )))
    }
}

pub(crate) fn validate_remote_url_safety(raw_url: &str) -> Result<(), SecondBrainError> {
    let trimmed = raw_url.trim();
    if trimmed.is_empty()
        || trimmed.starts_with('-')
        || trimmed.chars().any(|character| character.is_control())
    {
        return Err(SecondBrainError::Sync(
            "Invalid Git remote URL configuration".to_string(),
        ));
    }
    if crate::project::is_unc_path(Path::new(trimmed)) {
        return Err(SecondBrainError::Sync(
            "Refusing network UNC Git remote path".to_string(),
        ));
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("ext::") {
        return Err(SecondBrainError::Sync(
            "Refusing unsafe Git ext:: transport URL".to_string(),
        ));
    }
    if lower.starts_with("http://") || lower.starts_with("git://") {
        return Err(SecondBrainError::Sync(
            "Refusing unencrypted Git remote URL; use https:// or SSH instead".to_string(),
        ));
    }
    if trimmed.contains("://") {
        let parsed = url::Url::parse(trimmed).map_err(|_| {
            SecondBrainError::Sync("Malformed Git remote URL configuration".to_string())
        })?;
        match parsed.scheme() {
            "https" => {
                if !parsed.username().is_empty() || parsed.password().is_some() {
                    return Err(SecondBrainError::Sync(
                        "Refusing Git remote URL with embedded credentials; use your OS Git credential manager or SSH".to_string(),
                    ));
                }
            }
            "ssh" => {
                if parsed.password().is_some() {
                    return Err(SecondBrainError::Sync(
                        "Refusing SSH Git remote URL with embedded password".to_string(),
                    ));
                }
            }
            "file" => {
                if let Some(host) = parsed.host_str()
                    && !host.is_empty()
                    && !host.eq_ignore_ascii_case("localhost")
                {
                    return Err(SecondBrainError::Sync(
                        "Refusing remote SMB file:// Git URL".to_string(),
                    ));
                }
            }
            other => {
                return Err(SecondBrainError::Sync(format!(
                    "Unsupported Git remote URL scheme: {other}"
                )));
            }
        }
    }
    Ok(())
}

pub(super) fn has_safe_relative_components(relative_path: &str) -> bool {
    if relative_path.is_empty()
        || relative_path.starts_with('/')
        || relative_path.ends_with('/')
        || relative_path.contains('\\')
        || relative_path
            .chars()
            .any(|character| character.is_control())
    {
        return false;
    }
    let components: Vec<Component<'_>> = Path::new(relative_path).components().collect();
    !components.is_empty()
        && components.iter().all(|component| match component {
            Component::Normal(segment) => segment
                .to_str()
                .is_some_and(|text| !text.is_empty() && text != "." && text != ".."),
            _ => false,
        })
}

pub(super) fn has_symlink_component(
    repo_dir: &Path,
    relative_path: &str,
) -> Result<bool, SecondBrainError> {
    let mut current = repo_dir.to_path_buf();
    for component in Path::new(relative_path).components() {
        let Component::Normal(segment) = component else {
            return Ok(true);
        };
        current.push(segment);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                if metadata.file_type().is_symlink() {
                    return Ok(true);
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                continue;
            }
            Err(source) => {
                return Err(SecondBrainError::Io {
                    path: current,
                    source,
                });
            }
        }
    }
    Ok(false)
}
