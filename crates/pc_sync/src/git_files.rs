//! What a project on this PC has that is not in Git yet, so the other PC can not
//! see it, and how it gets there when the person asks for that.

use std::{
    borrow::Cow,
    fs,
    io::Read as _,
    path::{Path, PathBuf},
};

use anyhow::{Context as _, Result, bail};
use second_brain::secrets::{ScanOptions, scan_filename, scan_text};
use serde::{Deserialize, Serialize};
use util::command::{Stdio, new_command};

use crate::projects::find_repository;

const MAX_SCANNED_BYTES: u64 = 10 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub is_new: bool,
}

/// One Git repository of a project.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Repository {
    pub name: String,
    pub branch: String,
    pub files: Vec<ChangedFile>,
    /// Commits that are only on this PC.
    pub not_pushed: usize,
}

impl Repository {
    pub fn is_in_git(&self) -> bool {
        self.files.is_empty() && self.not_pushed == 0
    }
}

/// The folders that Git knows, each one once.
fn repositories(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = paths
        .iter()
        .filter_map(|path| find_repository(path))
        .collect();
    roots.sort();
    roots.dedup();
    roots
}

async fn git(root: &Path, arguments: &[&str]) -> Result<String> {
    let output = new_command("git")
        .current_dir(root)
        .arg("--no-optional-locks")
        .args(arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .env("GIT_EDITOR", "true")
        .stdin(Stdio::null())
        .output()
        .await
        .context("Git does not start on this PC")?;
    if output.status.success() {
        return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
    }
    let error = String::from_utf8_lossy(&output.stderr);
    let reason = error
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
        .or_else(|| error.lines().map(str::trim).rfind(|line| !line.is_empty()))
        .unwrap_or("Git gave no reason");
    bail!("{reason}")
}

fn parse_status(status: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut parts = status.split('\0').filter(|part| !part.is_empty());
    while let Some(part) = parts.next() {
        let Some((state, path)) = part.split_at_checked(3) else {
            continue;
        };
        if state.starts_with(['R', 'C']) {
            // The old name comes after the new one.
            parts.next();
        }
        files.push(ChangedFile {
            path: path.to_string(),
            is_new: state.starts_with("??") || state.starts_with('A'),
        });
    }
    files
}

async fn look_at(root: &Path) -> Result<Repository> {
    let files = parse_status(&git(root, &["status", "--porcelain=v1", "-z"]).await?);
    let branch = git(root, &["branch", "--show-current"]).await?;
    let not_pushed = match git(root, &["rev-list", "--count", "HEAD", "--not", "--remotes"]).await {
        Ok(count) => count.trim().parse()?,
        // Without any commit there is no HEAD.
        Err(_) => 0,
    };
    Ok(Repository {
        name: root
            .file_name()
            .map_or_else(|| "Project".into(), |name| name.to_string_lossy().into()),
        branch: branch.trim().to_string(),
        files,
        not_pushed,
    })
}

/// Repositories without an address on the internet are left out, because their
/// files can not go to the other PC.
pub async fn look(paths: &[PathBuf]) -> Result<Vec<Repository>> {
    let mut result = Vec::new();
    for root in repositories(paths) {
        if !git(&root, &["remote"]).await?.trim().is_empty() {
            result.push(look_at(&root).await?);
        }
    }
    Ok(result)
}

/// Returns the repositories as they were before.
pub async fn commit_and_push(paths: &[PathBuf], from: &str) -> Result<Vec<Repository>> {
    let mut result = Vec::new();
    for root in repositories(paths) {
        if git(&root, &["remote"]).await?.trim().is_empty() {
            continue;
        }
        let repository = look_at(&root).await?;
        if !repository.is_in_git() {
            commit_and_push_one(&root, &repository, from)
                .await
                .with_context(|| repository.name.clone())?;
        }
        result.push(repository);
    }
    Ok(result)
}

async fn commit_and_push_one(root: &Path, repository: &Repository, from: &str) -> Result<()> {
    anyhow::ensure!(
        !repository.branch.is_empty(),
        "there is no branch to push. Choose a branch in the Git panel first"
    );
    let conflicts = git(root, &["ls-files", "--unmerged"]).await?;
    anyhow::ensure!(
        conflicts.trim().is_empty(),
        "there are conflicts. Solve them in the Git panel first"
    );
    ensure_no_secrets(root).await?;
    if !repository.files.is_empty() {
        git(root, &["add", "--all"]).await?;
        let message = format!("Work in progress from the {from}");
        git(root, &["commit", "--quiet", "--message", &message]).await?;
    }
    let has_upstream = git(root, &["rev-parse", "--abbrev-ref", "@{upstream}"])
        .await
        .is_ok();
    if has_upstream {
        git(root, &["push", "--quiet"]).await?;
    } else {
        let remotes = git(root, &["remote"]).await?;
        let remote = remotes
            .lines()
            .find(|remote| *remote == "origin")
            .or_else(|| remotes.lines().next())
            .context("no remote")?;
        git(root, &["push", "--quiet", "--set-upstream", remote, "HEAD"]).await?;
    }
    Ok(())
}

/// Fails when a push would send something that looks like a password or key.
pub async fn ensure_no_secrets(root: &Path) -> Result<()> {
    if let Some(place) = find_secret(root).await? {
        bail!(
            "{place} looks like a password or key, so nothing was committed or pushed. If it is \
             not one, commit and push in the Git panel"
        );
    }
    Ok(())
}

/// Looks in everything that a push would send, and tells where a secret is.
async fn find_secret(root: &Path) -> Result<Option<String>> {
    let status = git(
        root,
        &["status", "--porcelain=v1", "-z", "--untracked-files=all"],
    )
    .await?;
    for file in parse_status(&status) {
        if !root.join(&file.path).exists() {
            continue;
        }
        if !scan_filename(&file.path).is_empty() {
            return Ok(Some(file.path));
        }
        // Git does not show what is in new files.
        if file.is_new && new_file_has_secret(&root.join(&file.path))? {
            return Ok(Some(file.path));
        }
    }
    let mut changes = String::new();
    if git(root, &["rev-parse", "HEAD"]).await.is_ok() {
        changes = git(
            root,
            &["diff", "HEAD", "--no-color", "--no-ext-diff", "--unified=0"],
        )
        .await?;
        changes.push_str(
            &git(
                root,
                &[
                    "log",
                    "--patch",
                    "--no-color",
                    "--no-ext-diff",
                    "--unified=0",
                    "HEAD",
                    "--not",
                    "--remotes",
                ],
            )
            .await?,
        );
    }
    Ok(secret_in_changes(&changes))
}

fn new_file_has_secret(path: &Path) -> Result<bool> {
    // A link is pushed as a link, without the text of the file it points to.
    if !fs::symlink_metadata(path)?.is_file() {
        return Ok(false);
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(MAX_SCANNED_BYTES)
        .read_to_end(&mut bytes)?;
    Ok(text_of(&bytes).is_some_and(|text| text.lines().any(has_secret)))
}

/// `None` for files that are not text.
fn text_of(bytes: &[u8]) -> Option<Cow<'_, str>> {
    // `>` in Windows PowerShell writes UTF-16.
    let decode_utf16 = |bytes: &[u8], to_unit: fn([u8; 2]) -> u16| {
        let units = bytes
            .chunks_exact(2)
            .filter_map(|pair| Some(to_unit(pair.try_into().ok()?)))
            .collect::<Vec<_>>();
        Cow::Owned(String::from_utf16_lossy(&units))
    };
    match bytes {
        [0xff, 0xfe, text @ ..] => Some(decode_utf16(text, u16::from_le_bytes)),
        [0xfe, 0xff, text @ ..] => Some(decode_utf16(text, u16::from_be_bytes)),
        _ if bytes.contains(&0) => None,
        _ => Some(String::from_utf8_lossy(bytes)),
    }
}

fn secret_in_changes(changes: &str) -> Option<String> {
    let mut file = "A file";
    for line in changes.lines() {
        if let Some(path) = line.strip_prefix("+++ ") {
            file = path.strip_prefix("b/").unwrap_or(path);
            if file != "/dev/null" && !scan_filename(file).is_empty() {
                return Some(file.to_string());
            }
        } else if let Some(added) = line.strip_prefix('+')
            && has_secret(added)
        {
            return Some(file.to_string());
        }
    }
    None
}

fn has_secret(line: &str) -> bool {
    // In code, `password = read_password()` is fine and `password = "..."` is not.
    let has_value = line.contains(['"', '\'', '`']);
    scan_text(line, ScanOptions::default())
        .iter()
        .any(|finding| match finding.rule.as_str() {
            "credential_assignment" => has_value,
            "high_entropy_secret" | "disallowed_allow_marker" => false,
            _ => true,
        })
}

/// Gets what the other PC pushed. Never touches files that were changed here.
pub async fn pull(paths: &[PathBuf], there: &[Repository], can_switch: bool) -> Result<()> {
    for root in repositories(paths) {
        let here = look_at(&root).await?;
        let there = match there {
            [only] => Some(only),
            several => several.iter().find(|there| there.name == here.name),
        };
        let Some(there) = there.filter(|there| !there.branch.is_empty()) else {
            continue;
        };
        anyhow::ensure!(
            here.files.is_empty(),
            "{} has changes of its own there",
            here.name
        );
        git(&root, &["fetch", "--quiet"]).await?;
        if here.branch != there.branch {
            anyhow::ensure!(
                can_switch,
                "another chat is working there on another branch"
            );
            git(&root, &["checkout", "--quiet", &there.branch, "--"]).await?;
        }
        git(&root, &["merge", "--quiet", "--ff-only", "@{upstream}"])
            .await
            .with_context(|| format!("{} has commits of its own there", here.name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(folder: &Path, arguments: &[&str]) -> Result<()> {
        smol::block_on(async {
            git(folder, &["config", "user.name", "Test"]).await.ok();
            git(folder, &["config", "user.email", "test@a.example"])
                .await
                .ok();
            git(folder, arguments).await
        })?;
        Ok(())
    }

    #[test]
    fn test_work_goes_to_the_other_pc_through_git() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = temp.path().join("server.git");
        let laptop = temp.path().join("laptop");
        let desktop = temp.path().join("desktop");
        fs::create_dir_all(&server)?;
        run(&server, &["init", "--quiet", "--bare", "-b", "main"])?;
        for pc in [&laptop, &desktop] {
            fs::create_dir_all(pc)?;
            run(pc, &["init", "--quiet", "-b", "main"])?;
            let address = server.to_string_lossy();
            run(pc, &["remote", "add", "origin", &address])?;
        }
        fs::write(desktop.join("a.txt"), "one\n")?;
        let paths = [desktop.clone()];
        let before = smol::block_on(look(&paths))?;
        assert_eq!(before[0].files.len(), 1);
        assert!(before[0].files[0].is_new);
        smol::block_on(commit_and_push(&paths, "desktop"))?;
        assert!(smol::block_on(look(&paths))?[0].is_in_git());

        run(&laptop, &["fetch", "--quiet"])?;
        run(&laptop, &["checkout", "--quiet", "main"])?;

        run(&desktop, &["checkout", "--quiet", "-b", "work"])?;
        fs::write(desktop.join("a.txt"), "two\n")?;
        let there = smol::block_on(commit_and_push(&paths, "desktop"))?;
        assert_eq!(there[0].branch, "work");
        smol::block_on(pull(std::slice::from_ref(&laptop), &there, true))?;
        assert_eq!(fs::read_to_string(laptop.join("a.txt"))?.trim(), "two");

        // Work on the laptop itself stays as it is.
        fs::write(laptop.join("a.txt"), "mine\n")?;
        assert!(smol::block_on(pull(std::slice::from_ref(&laptop), &there, true)).is_err());
        assert_eq!(fs::read_to_string(laptop.join("a.txt"))?, "mine\n");
        Ok(())
    }

    #[test]
    fn test_secrets_are_not_pushed() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = temp.path().join("server.git");
        let pc = temp.path().join("pc");
        fs::create_dir_all(&server)?;
        fs::create_dir_all(&pc)?;
        run(&server, &["init", "--quiet", "--bare", "-b", "main"])?;
        run(&pc, &["init", "--quiet", "-b", "main"])?;
        run(&pc, &["remote", "add", "origin", &server.to_string_lossy()])?;
        fs::write(pc.join(".env"), "A=1\n")?;
        let paths = [pc.clone()];
        let error = smol::block_on(commit_and_push(&paths, "desktop"))
            .expect_err("a file with secrets went to Git");
        assert!(format!("{error:#}").contains(".env"));
        assert_eq!(smol::block_on(look(&paths))?[0].files.len(), 1);

        // Also when someone committed it before.
        run(&pc, &["add", "--all"])?;
        run(&pc, &["commit", "--quiet", "-m", "oops"])?;
        assert!(smol::block_on(commit_and_push(&paths, "desktop")).is_err());

        let secret = "password = \"correct-horse-battery-9\"\n";
        let long = format!("{}{secret}", "a line without anything\n".repeat(60_000));
        let utf16: Vec<u8> = [0xff, 0xfe]
            .into_iter()
            .chain(secret.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let with_other_bytes = [b"caf\xe9\n", secret.as_bytes()].concat();
        for text in [long.into_bytes(), utf16, with_other_bytes] {
            let path = temp.path().join("notes.txt");
            fs::write(&path, text)?;
            assert!(new_file_has_secret(&path)?);
        }
        let picture = temp.path().join("picture.png");
        fs::write(&picture, [&[0u8; 8], secret.as_bytes()].concat())?;
        assert!(!new_file_has_secret(&picture)?);

        assert!(has_secret("password = \"correct-horse-battery-9\""));
        assert!(!has_secret("let password = read_password_from_keychain();"));
        Ok(())
    }

    #[test]
    fn test_renamed_files_count_once() {
        let files = parse_status("R  new.rs\0old.rs\0 M b.rs\0?? c.rs\0");
        let names: Vec<_> = files
            .iter()
            .map(|file| (file.path.as_str(), file.is_new))
            .collect();
        assert_eq!(names, [("new.rs", false), ("b.rs", false), ("c.rs", true)]);
    }
}
