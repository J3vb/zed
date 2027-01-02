//! The own copy of the project for each task, and how its changes get into the
//! branch of the person. Only pushing, sending and receiving talk to
//! the internet.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use util::command::{Stdio, new_command};

use crate::task::{TaskId, Worktree};

/// More lines than this are not useful to read, and slow to show.
const MAX_CHANGES: usize = 2 * 1024 * 1024;
/// The last line of [`changes`] when they did not all fit. Lines of a file never
/// start like this.
pub const NOT_ALL_CHANGES: &str = "\\ Not all changes";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangedFile {
    pub path: String,
    pub added: u32,
    pub removed: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Merged {
    Yes,
    /// These files were changed on both sides. Nothing was merged.
    Conflicts(Vec<String>),
}

struct Output {
    success: bool,
    text: String,
    error: String,
}

async fn run(folder: &Path, index: Option<&Path>, arguments: &[&str]) -> Result<Output> {
    let mut command = new_command("git");
    command
        .current_dir(folder)
        .args(["-c", "core.quotePath=false"])
        .args(arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_EDITOR", "true")
        .env("LC_ALL", "C")
        .stdin(Stdio::null());
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    let output = command
        .output()
        .await
        .context("Git does not start on this PC")?;
    Ok(Output {
        success: output.status.success(),
        text: String::from_utf8_lossy(&output.stdout).into_owned(),
        error: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

impl Output {
    fn reason(&self) -> &str {
        self.error
            .lines()
            .map(str::trim)
            .find(|line| line.starts_with("fatal:") || line.starts_with("error:"))
            .or_else(|| {
                self.error
                    .lines()
                    .map(str::trim)
                    .rfind(|line| !line.is_empty())
            })
            .unwrap_or("Git gave no reason")
    }
}

async fn git(folder: &Path, arguments: &[&str]) -> Result<String> {
    let output = run(folder, None, arguments).await?;
    if output.success {
        return Ok(output.text);
    }
    bail!("{}", output.reason())
}

async fn has_commit(project: &Path) -> Result<bool> {
    let output = run(
        project,
        None,
        &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"],
    )
    .await?;
    Ok(output.success)
}

async fn is_in_git(project: &Path) -> Result<bool> {
    let output = run(project, None, &["rev-parse", "--is-inside-work-tree"]).await?;
    // Git can also refuse a project that it does know.
    ensure!(
        output.success || output.error.contains("not a git repository"),
        "{}",
        output.reason()
    );
    Ok(output.success)
}

/// Whether tasks can start from this project: they need a commit to copy.
pub async fn can_copy(project: &Path) -> Result<bool> {
    Ok(is_in_git(project).await? && has_commit(project).await?)
}

/// What a new repository leaves out: made by tools and often huge, or secret.
const LEFT_OUT: &str = "\
.env
.venv/
.vs/
__pycache__/
node_modules/
target/
";

/// Makes the first commit of a project, and a repository when there is none.
pub async fn put_in_git(project: &Path) -> Result<()> {
    if !is_in_git(project).await? {
        let ignored = project.join(".gitignore");
        if !ignored.exists() {
            std::fs::write(&ignored, LEFT_OUT)
                .with_context(|| format!("making {}", ignored.display()))?;
        }
        git(project, &["init", "--quiet"]).await?;
    }
    if !has_commit(project).await? {
        git(project, &["add", "--all"]).await?;
        git(
            project,
            &[
                "commit",
                "--quiet",
                "--no-verify",
                "--allow-empty",
                "--message",
                "First commit",
            ],
        )
        .await
        .context("Git could not make the first commit")?;
    }
    Ok(())
}

/// Makes a new branch and folder from what is committed in `project` now.
/// `folder` is where all worktrees are.
pub async fn create(project: &Path, folder: &Path, id: TaskId) -> Result<Worktree> {
    let into = git(project, &["branch", "--show-current"])
        .await
        .context("Put this project in Git first, so that every task gets its own copy")?
        .trim()
        .to_string();
    ensure!(
        !into.is_empty(),
        "Choose a branch in the Git panel first, so Zed knows where the changes go"
    );
    ensure!(
        has_commit(project).await?,
        "Make a first commit in this project, so that a task can start from it"
    );
    let short = id.simple().to_string()[..8].to_string();
    let branch = format!("orchestrator/{short}");
    let path = folder.join(&short);
    if path.exists() {
        // The last try stopped halfway.
        remove_folder(project, &path).await?;
    }
    std::fs::create_dir_all(folder)
        .with_context(|| format!("making the folder {}", folder.display()))?;
    let path_text = path_text(&path)?;
    git(
        project,
        &[
            "worktree", "add", "--quiet", "-B", &branch, path_text, "HEAD",
        ],
    )
    .await?;
    Ok(Worktree {
        path: path_text.to_string(),
        branch,
        into,
    })
}

fn path_text(path: &Path) -> Result<&str> {
    path.to_str()
        .context("the folder for worktrees has an unusual name")
}

async fn start_of(worktree: &Worktree) -> Result<String> {
    // After conflicts, the target is in the files before it is in a commit.
    if let Some(commit) = merging(Path::new(&worktree.path)).await? {
        return Ok(commit);
    }
    let commit = git(
        Path::new(&worktree.path),
        &[
            "merge-base",
            "HEAD",
            &format!("refs/heads/{}", worktree.into),
        ],
    )
    .await?;
    Ok(commit.trim().to_string())
}

/// An index that also has the new files, without touching the one of the agent.
async fn index_of(worktree: &Worktree) -> Result<own_index::Index> {
    let folder = Path::new(&worktree.path);
    let own = git(folder, &["rev-parse", "--absolute-git-dir"]).await?;
    let index = own_index::Index::copy(Path::new(own.trim()))?;
    let output = run(folder, Some(index.path()), &["add", "--all"]).await?;
    ensure!(output.success, "{}", output.reason());
    Ok(index)
}

mod own_index {
    use std::{
        fs,
        path::{Path, PathBuf},
    };

    use anyhow::Result;
    use util::ResultExt as _;

    pub struct Index(PathBuf);

    impl Index {
        pub fn copy(git_folder: &Path) -> Result<Self> {
            let path = git_folder.join(format!("orchestrator-index-{}", uuid::Uuid::new_v4()));
            let index = Self(path);
            let current = git_folder.join("index");
            if current.exists() {
                // Git compares this time with those of the files, and misses a
                // quick change when the copy looks newer than the original.
                let written = fs::metadata(&current)?.modified()?;
                fs::copy(current, &index.0)?;
                fs::File::options()
                    .write(true)
                    .open(&index.0)?
                    .set_modified(written)?;
            }
            Ok(index)
        }

        pub fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Index {
        fn drop(&mut self) {
            if self.0.exists() {
                fs::remove_file(&self.0).log_err();
            }
        }
    }
}

/// Everything that is different since the task started, committed or not.
pub async fn changed_files(worktree: &Worktree) -> Result<Vec<ChangedFile>> {
    let start = start_of(worktree).await?;
    let index = index_of(worktree).await?;
    let output = run(
        Path::new(&worktree.path),
        Some(index.path()),
        &[
            "diff",
            "--cached",
            "--numstat",
            "--no-renames",
            "--no-ext-diff",
            "-z",
            &start,
        ],
    )
    .await?;
    ensure!(output.success, "{}", output.reason());
    Ok(output
        .text
        .split('\0')
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let added = parts.next()?;
            let removed = parts.next()?;
            Some(ChangedFile {
                path: parts.next()?.to_string(),
                // A binary file has no lines.
                added: added.parse().unwrap_or(0),
                removed: removed.parse().unwrap_or(0),
            })
        })
        .collect())
}

/// The same changes as text, to read them on either PC.
pub async fn changes(worktree: &Worktree) -> Result<String> {
    let start = start_of(worktree).await?;
    let index = index_of(worktree).await?;
    let output = run(
        Path::new(&worktree.path),
        Some(index.path()),
        &[
            "diff",
            "--cached",
            "--no-color",
            "--no-renames",
            "--no-ext-diff",
            &start,
        ],
    )
    .await?;
    ensure!(output.success, "{}", output.reason());
    let mut text = output.text;
    if text.len() > MAX_CHANGES {
        text.truncate(text.floor_char_boundary(MAX_CHANGES));
        text.truncate(text.rfind('\n').map_or(0, |end| end + 1));
        text.push_str(NOT_ALL_CHANGES);
    }
    Ok(text)
}

async fn commit_all(worktree: &Worktree, title: &str) -> Result<()> {
    let folder = Path::new(&worktree.path);
    let unsolved = files_with_markers(folder).await?;
    ensure!(
        unsolved.is_empty(),
        "There are still conflicts in {}",
        unsolved.join(", ")
    );
    git(folder, &["add", "--all"]).await?;
    let is_clean = run(folder, None, &["diff", "--cached", "--quiet"])
        .await?
        .success;
    let is_merging = merging(folder).await?.is_some();
    if !is_clean || is_merging {
        git(
            folder,
            &["commit", "--quiet", "--no-verify", "--message", title],
        )
        .await?;
    }
    Ok(())
}

async fn merging(folder: &Path) -> Result<Option<String>> {
    let output = run(
        folder,
        None,
        &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"],
    )
    .await?;
    Ok(output.success.then(|| output.text.trim().to_string()))
}

async fn files_with_markers(folder: &Path) -> Result<Vec<String>> {
    let output = git(folder, &["diff", "--name-only", "--diff-filter=U", "-z"]).await?;
    let mut unsolved = Vec::new();
    for path in output.split('\0').filter(|path| !path.is_empty()) {
        // The agent does not tell Git which files it solved.
        if let Ok(text) = std::fs::read_to_string(folder.join(path))
            && text.lines().any(|line| line.starts_with("<<<<<<< "))
        {
            unsolved.push(path.to_string());
        }
    }
    Ok(unsolved)
}

/// The folder that has this branch open, if there is one.
async fn folder_of_branch(project: &Path, branch: &str) -> Result<Option<PathBuf>> {
    let list = git(project, &["worktree", "list", "--porcelain"]).await?;
    let wanted = format!("branch refs/heads/{branch}");
    let mut folder = None;
    for line in list.lines() {
        if let Some(path) = line.strip_prefix("worktree ") {
            folder = Some(PathBuf::from(path));
        } else if line == wanted {
            return Ok(folder);
        }
    }
    Ok(None)
}

/// Commits what the task made and merges it. Changes nothing when it does not fit.
pub async fn approve(project: &Path, worktree: &Worktree, title: &str) -> Result<Merged> {
    commit_all(worktree, title).await?;
    let into = format!("refs/heads/{}", worktree.into);
    let branch = format!("refs/heads/{}", worktree.branch);
    let try_merge = run(
        project,
        None,
        &[
            "merge-tree",
            "--write-tree",
            "--name-only",
            "--no-messages",
            "-z",
            &into,
            &branch,
        ],
    )
    .await?;
    let mut parts = try_merge.text.split('\0');
    let tree = parts.next().unwrap_or_default().trim().to_string();
    if !try_merge.success {
        let files: Vec<String> = parts
            .filter(|path| !path.is_empty())
            .map(str::to_string)
            .collect();
        ensure!(!files.is_empty(), "{}", try_merge.reason());
        return Ok(Merged::Conflicts(files));
    }
    let message = format!("Merge task: {title}");
    match folder_of_branch(project, &worktree.into).await? {
        Some(folder) => {
            let merged = git(
                &folder,
                &[
                    "merge",
                    "--quiet",
                    "--no-ff",
                    "--no-verify",
                    "--message",
                    &message,
                    &branch,
                ],
            )
            .await;
            if let Err(error) = merged {
                return Err(error.context(format!(
                    "{} has changes that are not committed yet, in files that this task also \
                     changed. Commit those first",
                    worktree.into
                )));
            }
        }
        None => {
            let old = git(project, &["rev-parse", &into]).await?;
            let new = git(
                project,
                &[
                    "commit-tree",
                    &tree,
                    "-p",
                    &into,
                    "-p",
                    &branch,
                    "-m",
                    &message,
                ],
            )
            .await?;
            git(project, &["update-ref", &into, new.trim(), old.trim()]).await?;
        }
    }
    Ok(Merged::Yes)
}

/// Merges the target into the task and leaves the conflicts for the agent.
pub async fn bring_in_target(worktree: &Worktree, title: &str) -> Result<()> {
    commit_all(worktree, title).await?;
    let folder = Path::new(&worktree.path);
    let output = run(
        folder,
        None,
        &[
            "merge",
            "--no-verify",
            "--no-edit",
            &format!("refs/heads/{}", worktree.into),
        ],
    )
    .await?;
    if !output.success {
        let unsolved = git(folder, &["diff", "--name-only", "--diff-filter=U"]).await?;
        ensure!(!unsolved.trim().is_empty(), "{}", output.reason());
    }
    Ok(())
}

async fn remote_of(project: &Path, branch: &str) -> Result<String> {
    let setting = format!("branch.{branch}.remote");
    let known = run(project, None, &["config", "--get", &setting]).await?;
    Ok(match known.text.trim() {
        "" | "." => "origin".into(),
        remote => remote.into(),
    })
}

/// Commits what a task did and pushes its branch, so that the other PC can get it.
pub async fn send(project: &Path, worktree: &Worktree, title: &str) -> Result<()> {
    commit_all(worktree, title).await?;
    let remote = remote_of(project, &worktree.into).await?;
    let reference = format!("refs/heads/{}", worktree.branch);
    git(
        project,
        &["push", "--quiet", "--no-verify", "--", &remote, &reference],
    )
    .await?;
    Ok(())
}

/// The other PC has the branch, so it is not needed on the server any more.
pub async fn forget_sent(project: &Path, worktree: &Worktree) -> Result<()> {
    ensure!(
        worktree.branch.starts_with("orchestrator/"),
        "Zed only deletes branches that it made for a task"
    );
    let remote = remote_of(project, &worktree.into).await?;
    let reference = format!("refs/heads/{}", worktree.branch);
    git(
        project,
        &[
            "push",
            "--quiet",
            "--no-verify",
            "--delete",
            "--",
            &remote,
            &reference,
        ],
    )
    .await?;
    Ok(())
}

/// Makes the copy of a task that the other PC sent.
pub async fn receive(
    project: &Path,
    folder: &Path,
    id: TaskId,
    sent: &Worktree,
) -> Result<Worktree> {
    let short = id.simple().to_string()[..8].to_string();
    ensure!(
        sent.branch == format!("orchestrator/{short}"),
        "This is not the branch of a task"
    );
    let remote = remote_of(project, &sent.into).await?;
    let into = format!("refs/heads/{}", sent.into);
    git(project, &["check-ref-format", &into]).await?;
    let path = folder.join(&short);
    if path.exists() {
        // The last try stopped halfway.
        remove_folder(project, &path).await?;
    }
    let branch = format!("+refs/heads/{0}:refs/heads/{0}", sent.branch);
    git(project, &["fetch", "--quiet", "--", &remote, &branch]).await?;
    if !run(project, None, &["show-ref", "--verify", "--quiet", &into])
        .await?
        .success
    {
        git(
            project,
            &["fetch", "--quiet", "--", &remote, &format!("{into}:{into}")],
        )
        .await?;
    }
    std::fs::create_dir_all(folder)
        .with_context(|| format!("making the folder {}", folder.display()))?;
    let path = path_text(&path)?;
    git(project, &["worktree", "add", "--quiet", path, &sent.branch]).await?;
    Ok(Worktree {
        path: path.to_string(),
        branch: sent.branch.clone(),
        into: sent.into.clone(),
    })
}

/// Sends the commits of a branch to where it came from. Never overwrites
/// anything there.
pub async fn push(project: &Path, branch: &str) -> Result<()> {
    let remote = remote_of(project, branch).await?;
    let reference = format!("refs/heads/{branch}");
    let output = run(
        project,
        None,
        &["push", "--set-upstream", "--", &remote, &reference],
    )
    .await?;
    ensure!(
        output.success,
        "Could not push {branch}: {}",
        output.reason()
    );
    Ok(())
}

/// Deletes the folder and the branch of the task.
pub async fn remove(project: &Path, worktree: &Worktree) -> Result<()> {
    ensure!(
        worktree.branch.starts_with("orchestrator/"),
        "Zed only deletes branches that it made for a task"
    );
    remove_folder(project, Path::new(&worktree.path)).await?;
    let reference = format!("refs/heads/{}", worktree.branch);
    if run(
        project,
        None,
        &["show-ref", "--verify", "--quiet", &reference],
    )
    .await?
    .success
    {
        git(project, &["branch", "--quiet", "-D", &worktree.branch]).await?;
    }
    Ok(())
}

async fn remove_folder(project: &Path, path: &Path) -> Result<()> {
    if path.exists() {
        git(
            project,
            &["worktree", "remove", "--force", path_text(path)?],
        )
        .await?;
    }
    git(project, &["worktree", "prune"]).await?;
    Ok(())
}
