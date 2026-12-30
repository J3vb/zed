//! Collects what changed in the projects of a task. The agent of a task cannot run
//! commands, so it gets this together with the prompt.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context as _, Result, bail};
use chrono::{DateTime, Utc};
use futures::{FutureExt as _, select_biased};
use gpui::BackgroundExecutor;
use util::command::{Stdio, new_command};

const MAX_COMMITS: &str = "--max-count=150";
const MAX_FILES: usize = 60;
const MAX_BRANCHES: &str = "--count=20";
/// More branches than this do not fit in a command on Windows.
const MAX_SEEN: usize = 300;
/// Half of what fits in a small local model, for all projects together.
const MAX_TEXT: usize = 60_000;
const FETCH_TIME: Duration = Duration::from_secs(90);

/// The newest commit of every branch, by repository.
pub(crate) type SeenCommits = HashMap<String, Vec<String>>;

pub(crate) struct ProjectPlace {
    pub name: String,
    pub folders: Vec<PathBuf>,
}

#[derive(Default)]
pub(crate) struct Changes {
    pub text: String,
    pub seen: SeenCommits,
}

async fn git(root: &Path, arguments: &[&str]) -> Result<String> {
    let output = new_command("git")
        .current_dir(root)
        .arg("--no-optional-locks")
        .args(["-c", "core.quotepath=off", "-c", "color.ui=false"])
        .args(arguments)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        .stdin(Stdio::null())
        .kill_on_drop(true)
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
        .unwrap_or("Git gave no reason");
    bail!("{reason}")
}

async fn fetch(root: &Path, executor: &BackgroundExecutor) -> Result<()> {
    if git(root, &["remote"]).await?.trim().is_empty() {
        return Ok(());
    }
    let mut timeout = executor.timer(FETCH_TIME).fuse();
    select_biased! {
        fetched = git(root, &["fetch", "--all", "--quiet"]).fuse() => fetched.map(|_| ()),
        _ = timeout => bail!("it took too long"),
    }
}

/// What a repository is called in [`SeenCommits`], the same on both PCs.
async fn repository_name(root: &Path) -> String {
    match git(root, &["remote", "get-url", "origin"]).await {
        Ok(address) if !address.trim().is_empty() => {
            let address = address.trim().trim_end_matches(".git");
            // An address can have a password in front.
            address.rsplit('@').next().unwrap_or(address).to_lowercase()
        }
        _ => root.to_string_lossy().into_owned(),
    }
}

async fn tips(root: &Path) -> Result<Vec<String>> {
    let tips = git(
        root,
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await?;
    let mut tips: Vec<String> = tips.lines().map(str::to_string).collect();
    tips.sort();
    tips.dedup();
    Ok(tips)
}

/// By date this misses commits that were made before the last run and pushed after
/// it. So when the last run is known, its commits are left out instead.
async fn commits(root: &Path, from: DateTime<Utc>, seen: Option<&Vec<String>>) -> Result<String> {
    let format = "--pretty=format:%h %cd %an: %s%d";
    let mut arguments = vec![
        "log",
        "--branches",
        "--remotes",
        MAX_COMMITS,
        "--date=format:%Y-%m-%d %H:%M",
        "--shortstat",
        format,
    ];
    if let Some(seen) = seen.filter(|seen| !seen.is_empty()) {
        let mut with_seen = arguments.clone();
        with_seen.push("--not");
        with_seen.extend(seen.iter().map(String::as_str));
        // Fails when one of them is not on this PC.
        if let Ok(commits) = git(root, &with_seen).await {
            return Ok(commits);
        }
    }
    let since = format!("--since={}", from.to_rfc3339());
    arguments.push(&since);
    git(root, &arguments).await
}

async fn describe(
    root: &Path,
    from: DateTime<Utc>,
    seen: Option<&Vec<String>>,
) -> Result<(String, Vec<String>)> {
    let tips = tips(root).await?;
    let branch = git(root, &["branch", "--show-current"]).await?;
    let mut text = format!("Branch on this PC: {}\n", branch.trim());

    text.push_str("\nNew commits:\n");
    let commits = commits(root, from, seen).await?;
    if commits.trim().is_empty() {
        text.push_str("None.\n");
    } else {
        for line in commits.lines().filter(|line| !line.trim().is_empty()) {
            text.push_str(line);
            text.push('\n');
        }
    }

    let status = git(root, &["status", "--short"]).await?;
    text.push_str("\nFiles on this PC that are not committed yet:\n");
    if status.trim().is_empty() {
        text.push_str("None.\n");
    } else {
        let count = status.lines().count();
        for line in status.lines().take(MAX_FILES) {
            text.push_str(line);
            text.push('\n');
        }
        if count > MAX_FILES {
            text.push_str(&format!("and {} more\n", count - MAX_FILES));
        }
    }

    // Without any commit there is no HEAD.
    let open_branches = git(
        root,
        &[
            "for-each-ref",
            "--no-merged=HEAD",
            "--sort=-committerdate",
            MAX_BRANCHES,
            // `origin/HEAD` is only another name for one of the other branches.
            "--format=%(if)%(symref)%(then)%(else)%(refname:short), last commit \
             %(committerdate:short): %(subject)%(end)",
            "refs/heads",
            "refs/remotes",
        ],
    )
    .await
    .unwrap_or_default();
    let open_branches: Vec<&str> = open_branches
        .lines()
        .filter(|line| !line.trim().is_empty())
        .collect();
    if !open_branches.is_empty() {
        text.push_str("\nBranches with work that is not in the branch above:\n");
        text.push_str(&open_branches.join("\n"));
        text.push('\n');
    }
    Ok((text, tips))
}

fn shorten(text: &mut String, max: usize) {
    if text.len() <= max {
        return;
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("\n(the rest is left out, because it is too long)\n");
}

/// A project where Git gives an error does not stop the others: the text says so.
pub(crate) async fn collect(
    projects: &[ProjectPlace],
    from: DateTime<Utc>,
    seen: &SeenCommits,
    get_commits: bool,
    executor: &BackgroundExecutor,
) -> Changes {
    let mut changes = Changes::default();
    let max = MAX_TEXT / projects.len().max(1);
    for project in projects {
        let mut roots: Vec<PathBuf> = Vec::new();
        for folder in &project.folders {
            if let Ok(root) = git(folder, &["rev-parse", "--show-toplevel"]).await {
                let root = PathBuf::from(root.trim());
                if !roots.contains(&root) {
                    roots.push(root);
                }
            }
        }
        let mut text = String::new();
        if roots.is_empty() {
            text.push_str("This project does not use Git, so its changes are not known.\n");
        }
        for root in roots {
            if get_commits && let Err(error) = fetch(&root, executor).await {
                text.push_str(&format!(
                    "Could not get new commits ({error:#}). Work that was pushed from another PC \
                     can be missing. Say so in your answer.\n"
                ));
            }
            let name = repository_name(&root).await;
            match describe(&root, from, seen.get(&name)).await {
                Ok((description, tips)) => {
                    text.push_str(&description);
                    if tips.len() <= MAX_SEEN {
                        changes.seen.insert(name, tips);
                    }
                }
                Err(error) => {
                    text.push_str(&format!("Git gave an error here: {error:#}\n"));
                }
            }
        }
        shorten(&mut text, max);
        changes
            .text
            .push_str(&format!("# Project {}\n\n{text}\n", project.name));
    }
    changes
}

#[cfg(test)]
mod tests {
    use std::fs;

    use chrono::TimeDelta;
    use gpui::TestAppContext;

    use super::*;

    async fn run(folder: &Path, arguments: &[&str]) -> Result<()> {
        let mut all = vec!["-c", "user.name=Test", "-c", "user.email=test@a.example"];
        all.extend(arguments);
        git(folder, &all).await?;
        Ok(())
    }

    async fn commit(folder: &Path, name: &str) -> Result<()> {
        fs::write(folder.join(format!("{name}.txt")), name)?;
        run(folder, &["add", "--all"]).await?;
        run(folder, &["commit", "--quiet", "-m", name]).await
    }

    #[gpui::test]
    async fn test_sees_work_that_was_pushed_later(cx: &mut TestAppContext) {
        cx.executor().allow_parking();
        see_work_that_was_pushed_later(cx.executor())
            .await
            .expect("Git works");
    }

    async fn see_work_that_was_pushed_later(executor: BackgroundExecutor) -> Result<()> {
        let temp = tempfile::tempdir()?;
        let server = temp.path().join("server.git");
        let laptop = temp.path().join("laptop");
        let desktop = temp.path().join("desktop");
        for folder in [&server, &laptop, &desktop] {
            fs::create_dir_all(folder)?;
        }
        run(&server, &["init", "--quiet", "--bare", "-b", "main"]).await?;
        for pc in [&laptop, &desktop] {
            run(pc, &["init", "--quiet", "-b", "main"]).await?;
            let address = server.to_string_lossy();
            run(pc, &["remote", "add", "origin", &address]).await?;
        }
        commit(&desktop, "first").await?;
        run(&desktop, &["push", "--quiet", "origin", "main"]).await?;

        let projects = [ProjectPlace {
            name: "zed".into(),
            folders: vec![laptop.clone()],
        }];
        let an_hour_ago = Utc::now() - TimeDelta::hours(1);
        let first = collect(&projects, an_hour_ago, &SeenCommits::new(), true, &executor).await;
        assert!(first.text.contains("Test: first"), "{}", first.text);
        assert!(first.text.starts_with("# Project zed\n"));

        // Made before the next run, and only pushed after it.
        commit(&desktop, "second").await?;
        let second = collect(&projects, Utc::now(), &first.seen, true, &executor).await;
        assert!(
            second.text.contains("New commits:\nNone."),
            "{}",
            second.text
        );
        run(&desktop, &["push", "--quiet", "origin", "main"]).await?;
        let later = Utc::now() + TimeDelta::hours(1);

        let without = collect(&projects, later, &second.seen, false, &executor).await;
        assert!(!without.text.contains("Test: second"));
        let third = collect(&projects, later, &second.seen, true, &executor).await;
        assert!(third.text.contains("Test: second"), "{}", third.text);
        assert!(!third.text.contains("Test: first"), "{}", third.text);
        assert!(
            !laptop.join("second.txt").exists(),
            "the files stay the same"
        );

        fs::write(laptop.join("new.txt"), "x")?;
        run(&laptop, &["remote", "set-url", "origin", "/not/there"]).await?;
        let broken = collect(&projects, later, &third.seen, true, &executor).await;
        assert!(broken.text.contains("Could not get new commits"));
        assert!(broken.text.contains("?? new.txt"), "{}", broken.text);
        Ok(())
    }

    #[test]
    fn test_shorten() {
        let mut text = "é".repeat(10);
        shorten(&mut text, 5);
        assert!(text.starts_with("éé\n(the rest"));
    }
}
