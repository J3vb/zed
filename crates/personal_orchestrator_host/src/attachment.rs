use std::{path::PathBuf, sync::Arc};

use anyhow::{Context as _, Result, ensure};
use git::repository::{GitRepository as _, RealGitRepository};
use gpui::{App, AppContext as _, AsyncApp, Entity, Task};
use personal_network::SharedProject;
use personal_orchestrator::{Memory, Project as EngineProject};
use personal_project::PersonalProject;
use project::Project;
use second_brain_ui::SecondBrainStore;

use crate::{Host, plans, ready};

#[derive(Clone)]
pub struct Source {
    pub share: SharedProject,
    pub project: Entity<Project>,
    pub files: Entity<PersonalProject>,
    pub root: PathBuf,
    pub shared: bool,
    pub notebook: Option<PathBuf>,
}

impl Source {
    pub fn check(&self, cx: &mut App) -> Result<()> {
        self.files
            .update(cx, |files, cx| files.require_trust(cx))
            .context("Trust this project on the laptop first")?;
        if self.share.rights.notes {
            let store = SecondBrainStore::global(cx);
            let store = store.read(cx);
            ensure!(
                store.folder() == self.notebook.as_deref()
                    && (!self.shared || store.sharing_notes()),
                "Check the shared Second Brain folder on the laptop"
            );
        }
        Ok(())
    }

    async fn prepare(&self, directory: PathBuf, cx: &mut AsyncApp) -> Result<EngineProject> {
        let mut project = EngineProject::new(self.share.clone())?;
        if self.share.rights.notes && self.notebook.is_some() {
            let opened = cx
                .update(|cx| SecondBrainStore::global(cx).update(cx, |store, cx| store.open(cx)))
                .await
                .map_err(|_| anyhow::anyhow!("Check the Second Brain folder"))?;
            let root = self.root.clone();
            let memory = cx
                .background_spawn(async move {
                    let workspace = opened
                        .brain
                        .workspace_project(&root)?
                        .context("Connect this project to Second Brain first")?;
                    Memory::new(
                        opened.brain.clone(),
                        opened.agent_writes.clone(),
                        workspace.slug,
                    )
                })
                .await?;
            project = project.with_memory(memory)?;
        }
        let root = self.root.clone();
        let can_edit = self.share.rights.edit;
        let executor = cx.background_executor().clone();
        cx.background_spawn(async move {
            let dotgit = root.join(".git");
            if can_edit && dotgit.try_exists()? {
                let git = which::which("git").context("Install Git or check its system path")?;
                let repository =
                    Arc::new(RealGitRepository::new(&dotgit, None, Some(git), executor)?);
                repository.set_trusted(true);
                let worktrees = directory.join("worktrees");
                std::fs::create_dir_all(&worktrees)?;
                project = project.with_repository(repository, &worktrees).await?;
            }
            Ok(project)
        })
        .await
    }
}

impl Host {
    pub fn pending_projects(cx: &App) -> Task<Result<Vec<String>>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Ok(Vec::new()));
        };
        let opening = host.read(cx).opening.clone();
        cx.spawn(async move |cx| {
            ready(opening)
                .await?
                .access(cx, |engine| engine.pending_projects())
                .await
        })
    }

    pub fn bind(source: Source, cx: &mut App) -> Task<Result<()>> {
        let Some(host) = Self::get(cx) else {
            return Task::ready(Err(anyhow::anyhow!("Coordinator unavailable")));
        };
        let current = host.read(cx);
        if current.stopping {
            return Task::ready(Err(anyhow::anyhow!("Wait for the coordinator to stop")));
        }
        if let Some(previous) = current.sources.get(&source.share.id)
            && previous.project == source.project
            && previous.share == source.share
            && previous.notebook == source.notebook
            && previous.root == source.root
        {
            return Task::ready(source.check(cx));
        }
        let epoch = current.epoch;
        let directory = current.directory.clone();
        let opening = current.opening.clone();
        let id = source.share.id.clone();
        if let Err(error) = source.check(cx) {
            return Task::ready(Err(error));
        }
        cx.spawn(async move |cx| {
            let laptop = ready(opening).await?;
            let prepared = source.prepare(directory, cx).await?;
            let model = cx.update(|cx| {
                ensure!(
                    host.read(cx).epoch == epoch && !host.read(cx).stopping,
                    "The laptop session changed"
                );
                source.check(cx)?;
                Ok::<_, anyhow::Error>(plans::managed_model(cx))
            })?;
            let active = laptop
                .access(cx, move |engine| {
                    if let Some(model) = model {
                        engine.set_local_model(model)?;
                    }
                    engine.attach(prepared)?;
                    engine.active_tasks()
                })
                .await?;
            host.update(cx, |host, cx| {
                ensure!(
                    host.epoch == epoch && !host.stopping,
                    "The project is no longer shared"
                );
                host.sources.insert(id, source);
                host.active = active;
                host.kick(cx);
                cx.notify();
                Ok(())
            })
        })
    }

    pub fn connected(id: &str, cx: &App) -> bool {
        Self::get(cx).is_some_and(|host| host.read(cx).sources.contains_key(id))
    }
}
