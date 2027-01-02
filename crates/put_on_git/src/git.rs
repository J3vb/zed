use anyhow::{Context as _, Result, bail};
use futures::{AsyncReadExt as _, AsyncWriteExt as _, future::try_join3};
use std::{
    path::{Path, PathBuf},
    process::{ExitStatus, Stdio},
};
use util::{ResultExt as _, command::new_std_command, process::Child};

/// What Git knows about a folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectState {
    NoGit,
    /// The folder is part of a Git folder higher up.
    InsideOther(PathBuf),
    OnlyLocal {
        branch: Option<String>,
        has_commits: bool,
    },
    OnGitHub {
        branch: Option<String>,
        url: String,
    },
    OtherRemote {
        branch: Option<String>,
    },
}

/// Git starts helper programs, and those must stop too when the work is stopped.
pub(crate) struct RunningGit {
    child: Child,
    finished: bool,
}

impl RunningGit {
    pub fn child(&mut self) -> &mut Child {
        &mut self.child
    }

    pub async fn status(&mut self) -> Result<ExitStatus> {
        let status = self.child.status().await?;
        self.finished = true;
        Ok(status)
    }
}

impl Drop for RunningGit {
    fn drop(&mut self) {
        if !self.finished {
            self.child.kill().log_err();
        }
    }
}

pub(crate) struct Git<'a> {
    directory: &'a Path,
    environment: Vec<(&'static str, &'static str)>,
}

impl<'a> Git<'a> {
    pub fn new(directory: &'a Path) -> Self {
        Self {
            directory,
            environment: vec![
                ("GIT_TERMINAL_PROMPT", "0"),
                // An empty value also turns off `core.askPass` and `SSH_ASKPASS`.
                ("GIT_ASKPASS", ""),
                ("LC_ALL", "C"),
            ],
        }
    }

    /// Git Credential Manager then only answers with a sign-in it already has.
    pub fn without_windows(mut self) -> Self {
        self.environment.push(("GCM_INTERACTIVE", "never"));
        self
    }

    pub fn spawn(&self, arguments: &[&str]) -> Result<RunningGit> {
        let mut command = new_std_command("git");
        command
            .current_dir(self.directory)
            .args(arguments)
            .envs(self.environment.iter().copied());
        for variable in ["GIT_DIR", "GIT_WORK_TREE", "GIT_INDEX_FILE"] {
            command.env_remove(variable);
        }
        let child = Child::spawn(command, Stdio::piped(), Stdio::piped(), Stdio::piped())
            .context("Git could not be started. Is Git installed?")?;
        Ok(RunningGit {
            child,
            finished: false,
        })
    }

    pub async fn output(
        &self,
        arguments: &[&str],
        input: &[u8],
    ) -> Result<(ExitStatus, Vec<u8>, String)> {
        let mut running = self.spawn(arguments)?;
        let child = running.child();
        let mut stdin = child.stdin.take().context("Git has no input")?;
        let mut stdout = child.stdout.take().context("Git has no output")?;
        let mut stderr = child.stderr.take().context("Git has no error output")?;
        let (_, output, errors) = try_join3(
            async move {
                // On Windows the input is still on its way after `write_all`, and
                // is lost if the pipe is dropped before it is closed.
                let written = async {
                    stdin.write_all(input).await?;
                    stdin.close().await
                };
                match written.await {
                    // Git may be done before it has read everything.
                    Err(error) if error.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
                    result => result,
                }
            },
            async move {
                let mut output = Vec::new();
                stdout.read_to_end(&mut output).await.map(|_| output)
            },
            async move {
                let mut errors = Vec::new();
                stderr.read_to_end(&mut errors).await.map(|_| errors)
            },
        )
        .await?;
        let status = running.status().await?;
        Ok((
            status,
            output,
            String::from_utf8_lossy(&errors).into_owned(),
        ))
    }

    pub async fn run(&self, arguments: &[&str]) -> Result<String> {
        self.run_with_input(arguments, &[]).await
    }

    pub async fn run_with_input(&self, arguments: &[&str], input: &[u8]) -> Result<String> {
        let (status, output, errors) = self.output(arguments, input).await?;
        if !status.success() {
            bail!("{}", readable_error(&errors));
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    }

    /// The trimmed output, or `None` if Git fails or has nothing to say.
    pub async fn read(&self, arguments: &[&str]) -> Result<Option<String>> {
        let (status, output, _) = self.output(arguments, &[]).await?;
        let output = String::from_utf8_lossy(&output).trim().to_string();
        Ok((status.success() && !output.is_empty()).then_some(output))
    }

    pub async fn list(&self, arguments: &[&str]) -> Result<Vec<String>> {
        Ok(self
            .run(arguments)
            .await?
            .split('\0')
            .filter(|entry| !entry.is_empty())
            .map(ToString::to_string)
            .collect())
    }
}

/// The lines in which Git says what went wrong.
pub(crate) fn readable_error(errors: &str) -> String {
    let lines = errors
        .split(['\n', '\r'])
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>();
    let important = lines
        .iter()
        .filter(|line| {
            ["fatal:", "error:", "remote:", "!"]
                .iter()
                .any(|start| line.starts_with(start))
        })
        .copied()
        .collect::<Vec<_>>();
    let chosen = if important.is_empty() {
        lines
    } else {
        important
    };
    if chosen.is_empty() {
        return "Git stopped without saying why.".to_string();
    }
    chosen.into_iter().take(8).collect::<Vec<_>>().join("\n")
}

/// Without a start of a program, so it is cheap for a long list of projects.
fn git_folder(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|ancestor| ancestor.join(".git").exists())
}

pub async fn project_state(path: PathBuf) -> Result<ProjectState> {
    match git_folder(&path) {
        None => return Ok(ProjectState::NoGit),
        Some(folder) if folder != path => {
            return Ok(ProjectState::InsideOther(folder.to_path_buf()));
        }
        Some(_) => {}
    }
    let git = Git::new(&path);
    let remotes = git.run(&["remote"]).await?;
    let branch = git.read(&["symbolic-ref", "--short", "-q", "HEAD"]).await?;
    if remotes.trim().is_empty() {
        let has_commits = head(&git).await?.is_some();
        return Ok(ProjectState::OnlyLocal {
            branch,
            has_commits,
        });
    }
    let url = match git.read(&["remote", "get-url", "origin"]).await? {
        Some(url) => github_page(&url),
        None => None,
    };
    Ok(match url {
        Some(url) => ProjectState::OnGitHub { branch, url },
        None => ProjectState::OtherRemote { branch },
    })
}

pub(crate) async fn head(git: &Git<'_>) -> Result<Option<String>> {
    git.read(&["rev-parse", "--verify", "-q", "HEAD^{commit}"])
        .await
}

/// The number of files with changes that are not in a commit.
pub async fn unsaved_changes(path: PathBuf) -> Result<usize> {
    Ok(Git::new(&path)
        .run(&[
            "-c",
            "core.fsmonitor=false",
            "status",
            "--porcelain",
            "--no-renames",
        ])
        .await?
        .lines()
        .count())
}

/// The web page of a GitHub remote, without any sign-in that is in the address.
fn github_page(remote: &str) -> Option<String> {
    let path = if let Some((scheme, rest)) = remote.split_once("://") {
        if !["https", "http", "ssh", "git"].contains(&scheme) {
            return None;
        }
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?;
        let host = host.split(':').next()?;
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        let (host, path) = remote.split_once(':')?;
        if !host.rsplit('@').next()?.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    };
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let (owner, name) = path.split_once('/')?;
    let is_plain = |part: &str| {
        !part.is_empty()
            && part
                .chars()
                .all(|character| character.is_ascii_alphanumeric() || "-_.".contains(character))
    };
    (is_plain(owner) && is_plain(name)).then(|| format!("https://github.com/{owner}/{name}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_git_gets_all_input() {
        smol::block_on(async {
            let folder = tempfile::tempdir().unwrap();
            let git = Git::new(folder.path());
            let input = b"0123456789abcde\n".repeat(20_000);
            for length in [16, input.len()] {
                for _ in 0..10 {
                    let (_, output, _) =
                        git.output(&["stripspace"], &input[..length]).await.unwrap();
                    assert_eq!(output.len(), length);
                }
            }
        });
    }

    #[test]
    fn test_github_page() {
        let page = Some("https://github.com/someone/garden".to_string());
        for remote in [
            "https://github.com/someone/garden.git",
            "https://name:secret@github.com/someone/garden",
            "git@github.com:someone/garden.git",
            "ssh://git@github.com:22/someone/garden.git/",
        ] {
            assert_eq!(github_page(remote), page, "{remote}");
        }
        for remote in [
            "https://gitlab.com/someone/garden.git",
            "https://github.com.example.com/someone/garden",
            "file:///github.com/someone/garden",
            "../garden",
        ] {
            assert_eq!(github_page(remote), None, "{remote}");
        }
    }
}
