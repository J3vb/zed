use std::{
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, ensure};
use personal_orchestrator::{Checkout, Tool, ToolResult};
use util::command::{Command, Stdio, new_command};

#[cfg(test)]
mod tests;

fn valid_component(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|number| {
            matches!(
                number,
                "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        });
    !part.is_empty()
        && !part.starts_with('.')
        && !part.contains([':', '\\', '<', '>', '"', '|', '?', '*'])
        && !part.ends_with(['.', ' '])
        && !part.contains(char::is_control)
        && !device
}

fn target(root: &Path, path: &str, create: bool) -> Result<PathBuf> {
    ensure!(
        path.split('/').all(valid_component),
        "Use a relative path inside the worktree"
    );
    let root = dunce::canonicalize(root)?;
    let mut current = root.clone();
    let mut parts = path.split('/').peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        match fs::symlink_metadata(&current) {
            Ok(metadata) => {
                ensure!(
                    !metadata.is_symlink() && dunce::canonicalize(&current)? == current,
                    "Links are not allowed in task file paths"
                );
                if parts.peek().is_some() {
                    ensure!(metadata.is_dir(), "A folder was expected");
                } else {
                    ensure!(metadata.is_file(), "Choose a regular file");
                }
            }
            Err(error) if create && error.kind() == std::io::ErrorKind::NotFound => {
                if parts.peek().is_some() {
                    fs::create_dir(&current)?;
                    ensure!(
                        dunce::canonicalize(&current)? == current,
                        "The folder changed"
                    );
                }
            }
            Err(error) => return Err(error.into()),
        }
    }
    ensure!(
        current.starts_with(&root) && current != root,
        "Invalid project path"
    );
    Ok(current)
}

pub(super) fn listing(entries: Vec<(String, String)>) -> String {
    let mut paths = String::new();
    for (index, (path, _)) in entries.into_iter().enumerate() {
        if !path.split('/').all(valid_component) || !second_brain::scan_filename(&path).is_empty() {
            continue;
        }
        if index >= personal_network::MAX_VISIBLE_ENTRIES || paths.len() + path.len() > 6000 {
            paths.push_str("Narrow the search to see more files.");
            break;
        }
        paths.push_str(&path);
        paths.push('\n');
    }
    if paths.is_empty() {
        return "No matching project files.".into();
    }
    paths
}

pub(super) fn perform(root: &Path, tool: &Tool) -> Result<ToolResult> {
    match tool {
        Tool::ReadFile { path } => {
            let path = target(root, path, false)?;
            let mut text = String::new();
            File::open(path)?.take(8193).read_to_string(&mut text)?;
            ensure!(
                text.len() <= 8192 && !text.contains('\0'),
                "Choose a smaller text file"
            );
            ensure!(
                second_brain::scan_text(&text, Default::default()).is_empty(),
                "File contents may contain private information"
            );
            Ok(ToolResult::Success(if text.trim().is_empty() {
                "Empty file".to_owned()
            } else {
                text
            }))
        }
        Tool::WriteFile { path, content } => {
            ensure!(
                second_brain::scan_text(content, Default::default()).is_empty(),
                "Remove possible secrets from the proposed contents"
            );
            let destination = target(root, path, true)?;
            let directory = destination.parent().context("Missing worktree folder")?;
            let mut file = tempfile::NamedTempFile::new_in(directory)?;
            if destination.try_exists()? {
                file.as_file()
                    .set_permissions(fs::metadata(&destination)?.permissions())?;
            }
            file.write_all(content.as_bytes())?;
            file.as_file().sync_all()?;
            ensure!(
                target(root, path, true)? == destination,
                "The worktree changed"
            );
            file.persist(&destination)?;
            Ok(ToolResult::Success(format!(
                "Updated {path} in this task's worktree"
            )))
        }
        Tool::DeleteFile { path } => {
            fs::remove_file(target(root, path, false)?)?;
            Ok(ToolResult::Success(format!(
                "Deleted {path} from this task's worktree"
            )))
        }
        _ => anyhow::bail!("Expected a file action"),
    }
}

fn git(tree: &Checkout) -> Result<Command> {
    let mut git = new_command(which::which("git")?);
    git.current_dir(&tree.path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stderr(Stdio::null());
    Ok(git)
}

fn github_slug(remote: &str) -> Option<&str> {
    let path = remote
        .strip_prefix("https://github.com/")
        .or_else(|| remote.strip_prefix("git@github.com:"))?;
    let slug = path.strip_suffix(".git").unwrap_or(path);
    let (owner, repository) = slug.split_once('/')?;
    [owner, repository]
        .iter()
        .all(|part| {
            !part.is_empty()
                && !part.starts_with('.')
                && part
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || b"-_.".contains(&byte))
        })
        .then_some(slug)
}

pub(super) async fn publish(tree: &Checkout, tool: &Tool) -> Result<ToolResult> {
    let output = git(tree)?
        .args(["remote", "get-url", "--push", "--all", "origin"])
        .output()
        .await?;
    ensure!(
        output.status.success(),
        "Choose a GitHub origin on the laptop"
    );
    let origin = std::str::from_utf8(&output.stdout)?.trim();
    let slug =
        github_slug(origin).context("Choose one GitHub origin without embedded credentials")?;
    if let Tool::Merge { pull_request } = tool {
        return Ok(ToolResult::Failed(format!(
            "Review and merge on GitHub at https://github.com/{slug}/pull/{pull_request}. No merge was performed."
        )));
    }
    ensure!(matches!(tool, Tool::PushToGitHub), "Expected a push");
    let clean = git(tree)?.args(["status", "--porcelain"]).output().await?;
    ensure!(
        clean.status.success() && clean.stdout.is_empty(),
        "Commit the changes in the task worktree before pushing"
    );
    let reference = format!("refs/heads/{}", tree.branch);
    let status = git(tree)?
        .args([
            "push",
            "--porcelain",
            "origin",
            &format!("{reference}:{reference}"),
        ])
        .stdout(Stdio::null())
        .status()
        .await?;
    Ok(if status.success() {
        ToolResult::Success(format!("Pushed {} to {slug}", tree.branch))
    } else {
        ToolResult::Unknown
    })
}
