use crate::{
    Account, Allowance, GitHub, LeftOutFolder, Problem,
    check::ignore_line,
    check_folder, check_history,
    git::{Git, head, readable_error},
};
use anyhow::{Context as _, Result, bail};
use futures::{AsyncReadExt as _, channel::mpsc::UnboundedSender};
use std::{
    collections::{BTreeSet, HashSet},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    MakeGitFolder,
    SaveFirstVersion,
    MakeProject,
    SendFiles,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Progress {
    Started(Step),
    /// How much of the step is done, from 0 to 100.
    Percent(Step, u8),
    Finished(Step, String),
}

#[derive(Clone)]
pub struct Target {
    pub github: GitHub,
    pub account: Account,
    pub name: String,
    pub private: bool,
    /// The project on GitHub is there already, and empty.
    pub exists: bool,
}

#[derive(Clone)]
pub struct RunOptions {
    pub path: PathBuf,
    pub fallback_branch: String,
    pub left_out_files: BTreeSet<String>,
    pub kept_folders: HashSet<LeftOutFolder>,
    pub allowances: HashSet<Allowance>,
    pub account: Option<Account>,
    pub target: Option<Target>,
}

#[derive(Debug)]
pub enum Failure {
    /// Files changed after the person looked at the check.
    CheckAgain,
    Error(anyhow::Error),
}

impl From<anyhow::Error> for Failure {
    fn from(error: anyhow::Error) -> Self {
        Self::Error(error)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Outcome {
    pub branch: String,
    /// The page on GitHub.
    pub url: Option<String>,
}

/// Every step first looks whether it is done already, so a run that stopped
/// halfway can start again with the same options.
pub async fn run(
    options: RunOptions,
    progress: UnboundedSender<Progress>,
) -> Result<Outcome, Failure> {
    let report = |update| {
        // The receiver is gone when nobody looks any more.
        progress.unbounded_send(update).ok();
    };
    let git = Git::new(&options.path);
    let has_git = options.path.join(".git").exists();
    let has_commits = has_git && head(&git).await?.is_some();

    let first_version = if has_commits {
        None
    } else {
        Some(prepare_first_version(&options).await?)
    };

    report(Progress::Started(Step::MakeGitFolder));
    if !has_git {
        let branch = git
            .read(&["config", "--get", "init.defaultBranch"])
            .await?
            .unwrap_or_else(|| options.fallback_branch.clone());
        git.run(&["init", "-q", "-b", &branch])
            .await
            .context("The Git folder could not be made")?;
    }
    let branch = git
        .read(&["symbolic-ref", "--short", "-q", "HEAD"])
        .await?
        .context("This project is not on a branch. Choose a branch first.")?;
    report(Progress::Finished(
        Step::MakeGitFolder,
        format!("Branch: {branch}"),
    ));

    report(Progress::Started(Step::SaveFirstVersion));
    let saved = match first_version {
        Some(first_version) => {
            let count = save_first_version(&git, &options, first_version).await?;
            format!("{count} files")
        }
        None => "The project already had versions".to_string(),
    };
    report(Progress::Finished(Step::SaveFirstVersion, saved));

    let Some(target) = &options.target else {
        return Ok(Outcome { branch, url: None });
    };

    report(Progress::Started(Step::MakeProject));
    let commit = head(&git).await?.context("The first version is missing")?;
    // The last look, at exactly what will be sent.
    let problems = check_history(options.path.clone(), commit.clone()).await?;
    if has_open_problems(&problems, &options.allowances) {
        return Err(Failure::CheckAgain);
    }
    let Target {
        github,
        account,
        name,
        private,
        exists,
    } = target;
    if !exists {
        github.create(account, name, *private).await?;
    }
    report(Progress::Finished(
        Step::MakeProject,
        format!("{}/{name}", account.login),
    ));

    report(Progress::Started(Step::SendFiles));
    let page = github.page(&account.login, name);
    send_files(&git, &page, &branch, &commit, |percent| {
        report(Progress::Percent(Step::SendFiles, percent))
    })
    .await?;
    report(Progress::Finished(Step::SendFiles, String::new()));
    Ok(Outcome {
        branch,
        url: Some(page),
    })
}

fn has_open_problems(problems: &[Problem], allowances: &HashSet<Allowance>) -> bool {
    problems.iter().any(|problem| {
        problem
            .allowance()
            .is_none_or(|allowance| !allowances.contains(allowance))
    })
}

struct FirstVersion {
    files: Vec<String>,
    ignore_lines: Vec<String>,
}

async fn prepare_first_version(options: &RunOptions) -> Result<FirstVersion, Failure> {
    let check = check_folder(options.path.clone(), options.kept_folders.clone()).await?;
    let mut ignore_lines = check
        .folders
        .iter()
        .filter(|folder| !options.kept_folders.contains(folder))
        .map(LeftOutFolder::ignore_line)
        .collect::<Vec<_>>();
    let mut left_out = options.left_out_files.clone();
    for problem in &check.problems {
        if !problem.needs_choice() {
            left_out.insert(problem.path.clone());
        } else if !left_out.contains(&problem.path)
            && problem
                .allowance()
                .is_none_or(|allowance| !options.allowances.contains(allowance))
        {
            return Err(Failure::CheckAgain);
        }
    }
    ignore_lines.extend(left_out.iter().map(|path| ignore_line(path)));
    let files = check
        .files
        .into_iter()
        .filter(|file| !left_out.contains(file))
        .collect::<Vec<_>>();
    if files.is_empty() {
        return Err(Failure::Error(anyhow::anyhow!(
            "There are no files to put in Git yet."
        )));
    }
    Ok(FirstVersion {
        files,
        ignore_lines,
    })
}

async fn save_first_version(
    git: &Git<'_>,
    options: &RunOptions,
    first_version: FirstVersion,
) -> Result<usize> {
    let FirstVersion {
        mut files,
        ignore_lines,
    } = first_version;
    if add_ignore_lines(&options.path, &ignore_lines)? && !files.iter().any(|f| f == ".gitignore") {
        files.push(".gitignore".to_string());
    }

    // Someone may have staged files by hand before they were left out here.
    let chosen = files.iter().map(String::as_str).collect::<HashSet<_>>();
    let staged = git.list(&["ls-files", "-z", "--cached"]).await?;
    let unwanted = staged
        .iter()
        .map(String::as_str)
        .filter(|file| !chosen.contains(file))
        .collect::<Vec<_>>();
    if !unwanted.is_empty() {
        git.run_with_input(
            &["update-index", "-z", "--force-remove", "--stdin"],
            unwanted.join("\0").as_bytes(),
        )
        .await?;
    }

    git.run_with_input(
        &[
            "--literal-pathspecs",
            "add",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ],
        files.join("\0").as_bytes(),
    )
    .await
    .context("Git could not read all files")?;

    let mut arguments = Vec::new();
    let has_name = git.read(&["config", "user.name"]).await?.is_some();
    let has_email = git.read(&["config", "user.email"]).await?.is_some();
    if !has_name || !has_email {
        if let Some(account) = &options.account {
            let name = account.name.as_ref().unwrap_or(&account.login);
            git.run(&["config", "user.name", name]).await?;
            git.run(&["config", "user.email", &account.email()]).await?;
        } else {
            // Only for this version: later ones should ask for the real name.
            arguments.extend(["-c", "user.name=Zed", "-c", "user.email=zed@localhost"]);
        }
    }
    arguments.extend(["commit", "-q", "-m", "First version"]);
    git.run(&arguments)
        .await
        .context("The first version could not be saved")?;
    Ok(files.len())
}

/// Adds only what is not there yet. Returns whether there is a `.gitignore` to save.
fn add_ignore_lines(path: &Path, lines: &[String]) -> Result<bool> {
    let file = path.join(".gitignore");
    let content = match std::fs::read_to_string(&file) {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error).context("The .gitignore file can't be read"),
    };
    let present = content.lines().map(str::trim_end).collect::<HashSet<_>>();
    let missing = lines
        .iter()
        .filter(|line| !present.contains(line.as_str()))
        .collect::<Vec<_>>();
    if missing.is_empty() {
        return Ok(false);
    }
    let line_break = if content.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut updated = content.clone();
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push_str(line_break);
    }
    for line in missing {
        updated.push_str(line);
        updated.push_str(line_break);
    }
    std::fs::write(&file, updated).context("The .gitignore file can't be changed")?;
    Ok(true)
}

const NETWORK_ERRORS: &[&str] = &[
    "Could not resolve host",
    "Failed to connect",
    "Connection timed out",
    "Connection was reset",
    "Connection reset",
    "the remote end hung up unexpectedly",
];

/// The remote is only written down once all files are there. Until then the
/// project still counts as "only on this PC".
async fn send_files(
    git: &Git<'_>,
    page: &str,
    branch: &str,
    commit: &str,
    mut on_percent: impl FnMut(u8),
) -> Result<()> {
    let address = format!("{page}.git");
    let target = format!("{commit}:refs/heads/{branch}");
    let mut running = git.spawn(&["push", "--progress", &address, &target])?;
    let child = running.child();
    drop(child.stdin.take());
    drop(child.stdout.take());
    let mut stderr = child.stderr.take().context("Git has no error output")?;
    let mut errors = Vec::new();
    let mut buffer = [0; 4096];
    loop {
        let count = stderr.read(&mut buffer).await?;
        if count == 0 {
            break;
        }
        errors.extend_from_slice(buffer.get(..count).unwrap_or_default());
        let start = errors.len().saturating_sub(200);
        if let Some(percent) = errors
            .get(start..)
            .and_then(|end| percent_sent(&String::from_utf8_lossy(end)))
        {
            on_percent(percent);
        }
    }
    if !running.status().await?.success() {
        let errors = String::from_utf8_lossy(&errors);
        if NETWORK_ERRORS.iter().any(|error| errors.contains(error)) {
            bail!("The connection to GitHub was lost.");
        }
        bail!("{}", readable_error(&errors));
    }

    git.run(&["remote", "add", "origin", &address]).await?;
    git.run(&[
        "update-ref",
        &format!("refs/remotes/origin/{branch}"),
        commit,
    ])
    .await?;
    git.run(&["config", &format!("branch.{branch}.remote"), "origin"])
        .await?;
    git.run(&[
        "config",
        &format!("branch.{branch}.merge"),
        &format!("refs/heads/{branch}"),
    ])
    .await?;
    Ok(())
}

fn percent_sent(output: &str) -> Option<u8> {
    let (_, after) = output.rsplit_once("Writing objects:")?;
    let (number, _) = after.split_once('%')?;
    number.trim().parse().ok()
}
