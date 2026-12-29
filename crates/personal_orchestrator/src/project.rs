use std::path::{Path, PathBuf};
use std::sync::Arc;

use anyhow::{Context as _, Result, ensure};
use git::repository::{CreateWorktreeTarget, GitRepository, RealGitRepository};
use personal_network::SharedProject;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{Engine, Laptop, Memory, Step, Task, Tool, task::check_text};

#[derive(Clone)]
pub struct Project {
    pub(crate) share: SharedProject,
    pub(crate) memory: Option<Memory>,
    pub(crate) git: Option<Worktrees>,
}

impl Project {
    pub fn new(share: SharedProject) -> Result<Self> {
        check_text(&share.id, 256)?;
        ensure!(share.rights.agent, "Agent access is required");
        Ok(Self {
            share,
            memory: None,
            git: None,
        })
    }

    pub fn with_memory(mut self, memory: Memory) -> Result<Self> {
        ensure!(self.share.rights.notes, "Shared notes are disabled");
        self.memory = Some(memory);
        Ok(self)
    }

    pub async fn with_repository(
        mut self,
        repository: Arc<RealGitRepository>,
        directory: &Path,
    ) -> Result<Self> {
        self.git = Some(Worktrees::new(repository, directory).await?);
        Ok(self)
    }

    pub(crate) fn identity(&self) -> Result<String> {
        let git = self
            .git
            .as_ref()
            .map(|git| (&git.repository.git_dir, &git.directory));
        let memory = self.memory.as_ref().map(Memory::identity);
        Ok(serde_json::to_string(&(git, memory, self.share.rights))?)
    }

    pub(crate) fn authorize(&self, task: &Task) -> Result<()> {
        ensure!(task.project == self.share.id, "Project mismatch");
        let rights = self.share.rights;
        ensure!(rights.agent, "Agent access was revoked");
        if let Some(git) = &self.git {
            ensure!(git.repository.is_trusted(), "Repository trust was revoked");
        }
        if task.kind.needs_worktree() {
            ensure!(
                rights.edit && self.git.is_some() && task.checkout.is_some(),
                "Code and test tasks need a trusted Git repository and editing rights"
            );
        }
        match &task.step {
            Step::Checkout => ensure!(task.kind.needs_worktree(), "Unexpected checkout"),
            Step::Tool(tool) => {
                tool.validate()?;
                match tool {
                    Tool::ListFiles { .. } | Tool::ReadFile { .. } => {}
                    Tool::WriteFile { .. }
                    | Tool::DeleteFile { .. }
                    | Tool::PushToGitHub
                    | Tool::Merge { .. } => {
                        ensure!(
                            task.kind.needs_worktree() && rights.edit,
                            "This task cannot edit files"
                        );
                    }
                    Tool::RunCommand { .. } => {
                        ensure!(
                            task.kind.needs_worktree() && rights.terminal && rights.edit,
                            "Commands require an isolated checkout and terminal rights"
                        );
                    }
                    Tool::Remember { .. } => {
                        ensure!(
                            rights.notes && self.memory.is_some(),
                            "Project memory is disabled"
                        );
                    }
                }
            }
            Step::Model => {}
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Checkout {
    pub path: PathBuf,
    pub branch: String,
    pub base: String,
}

#[derive(Clone)]
pub(crate) struct Worktrees {
    repository: Arc<RealGitRepository>,
    preparation: Arc<futures::lock::Mutex<()>>,
    directory: PathBuf,
    pub base: String,
}

impl Worktrees {
    async fn new(repository: Arc<RealGitRepository>, directory: &Path) -> Result<Self> {
        ensure!(
            repository.is_trusted(),
            "Trust the repository on the laptop first"
        );
        let root = repository
            .working_directory
            .as_deref()
            .context("A working tree is required")?;
        let directory = dunce::canonicalize(directory)?;
        ensure!(
            directory.is_dir()
                && !directory.starts_with(dunce::canonicalize(root)?)
                && !directory.starts_with(dunce::canonicalize(&repository.common_dir)?),
            "Choose a separate worktree folder outside the repository"
        );
        let base = base_revision(&repository).await?;
        Ok(Self {
            repository,
            preparation: Arc::new(futures::lock::Mutex::new(())),
            directory,
            base,
        })
    }

    pub fn checkout(&self, id: Uuid, base: &str) -> Checkout {
        Checkout {
            path: self.directory.join(id.simple().to_string()),
            // Git cannot create orchestrator/<id> when the branch orchestrator exists.
            branch: format!("orchestrator-{}", id.simple()),
            base: base.to_owned(),
        }
    }

    pub async fn prepare(&self, task: &Task, create: bool) -> Result<()> {
        // Adding a worktree modifies shared Git metadata even for unrelated branches.
        // Release this guard before a task starts its model or tools.
        let _preparation = self.preparation.lock().await;
        ensure!(self.repository.is_trusted(), "Repository trust was revoked");
        let checkout = task.checkout.as_ref().context("No worktree assigned")?;
        let base = task.base.as_deref().context("No base revision")?;
        ensure!(
            checkout == &self.checkout(task.id, base)
                && dunce::canonicalize(&self.directory)? == self.directory,
            "Worktree binding changed"
        );
        if create {
            ensure!(
                !checkout.path.try_exists()?,
                "The task folder already exists"
            );
            self.repository
                .create_worktree(
                    CreateWorktreeTarget::NewBranch {
                        branch_name: checkout.branch.clone(),
                        base_sha: Some(base.to_owned()),
                    },
                    checkout.path.clone(),
                )
                .await?;
        }
        let branch = format!("refs/heads/{}", checkout.branch);
        ensure!(
            dunce::canonicalize(&checkout.path)? == checkout.path
                && checkout.path.join(".git").is_file(),
            "The task folder changed"
        );
        let worktrees = self.repository.worktrees().await?;
        let linked = worktrees
            .iter()
            .find(|tree| {
                !tree.is_main && !tree.is_bare && tree.ref_name.as_deref() == Some(branch.as_str())
            })
            .context("The task branch is no longer checked out")?;
        ensure!(
            dunce::canonicalize(&linked.path)? == checkout.path,
            "The task branch is in a different folder"
        );
        if create {
            ensure!(
                linked.sha.as_ref() == base,
                "Checkout started from an unexpected commit"
            );
        }
        Ok(())
    }
}

async fn base_revision(repository: &RealGitRepository) -> Result<String> {
    let base = repository
        .head_sha()
        .await
        .context("A committed base revision is required")?;
    ensure!(
        matches!(base.len(), 40 | 64) && base.bytes().all(|byte| byte.is_ascii_hexdigit()),
        "Expected a full Git object ID"
    );
    Ok(base)
}

pub struct Revision {
    project: String,
    repository: Arc<RealGitRepository>,
    base: String,
}

impl Laptop {
    pub async fn current_revision(
        &self,
        project: String,
        cx: &gpui::AsyncApp,
    ) -> Result<Option<Revision>> {
        let id = project.clone();
        let repository = self
            .access(cx, move |engine| {
                Ok(engine
                    .project(&id)?
                    .git
                    .as_ref()
                    .map(|git| git.repository.clone()))
            })
            .await?;
        let Some(repository) = repository else {
            return Ok(None);
        };
        let base = base_revision(&repository).await?;
        Ok(Some(Revision {
            project,
            repository,
            base,
        }))
    }
}

impl Engine {
    pub fn select_revision(&mut self, revision: Revision) -> Result<()> {
        let repository = self
            .projects
            .get_mut(&revision.project)
            .and_then(|project| project.git.as_mut())
            .context("Reopen the Git project")?;
        ensure!(
            Arc::ptr_eq(&revision.repository, &repository.repository),
            "The repository changed"
        );
        repository.base = revision.base;
        Ok(())
    }
}
