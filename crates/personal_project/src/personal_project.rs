use std::{path::Path, sync::Arc};

use anyhow::{Result, ensure};
use collections::HashMap;
use gpui::{App, AppContext as _, Context, Entity, EventEmitter, Task};
use personal_network::{Phase, Problem, Progress, Query, Response, Rights};
use project::{Project, ProjectPath, WorktreeId, trusted_worktrees::TrustedWorktrees};
use terminal::Terminal;
use uuid::Uuid;

mod documents;
mod terminals;

#[cfg(test)]
mod tests;

use documents::Document;
use terminals::TerminalTask;

pub struct PersonalProject {
    project: Entity<Project>,
    folders: Vec<(WorktreeId, Arc<Path>)>,
    documents: HashMap<ProjectPath, Document>,
    conflicts: HashMap<Uuid, Conflict>,
    terminals: HashMap<Uuid, TerminalTask>,
}

pub struct Conflict {
    pub path: String,
    pub version: String,
    pub current: String,
    pub disk: Option<String>,
    pub draft: String,
}

pub struct TerminalUpdated {
    pub id: Uuid,
}

impl EventEmitter<TerminalUpdated> for PersonalProject {}

impl PersonalProject {
    pub fn new(project: Entity<Project>, cx: &mut App) -> Result<Entity<Self>> {
        ensure!(
            project.read(cx).is_local(),
            "Only local projects can be shared"
        );
        let folders: Vec<_> = Self::folders(project.read(cx), cx).collect();
        ensure!(!folders.is_empty(), "A shared project needs a local folder");
        Ok(cx.new(|_| Self {
            project,
            folders,
            documents: HashMap::default(),
            conflicts: HashMap::default(),
            terminals: HashMap::default(),
        }))
    }

    pub fn query(&mut self, query: Query, cx: &mut Context<Self>) -> Task<Response> {
        if let Err(problem) = self.check_project(cx) {
            return Task::ready(Response::Error(problem));
        }
        match query {
            Query::Files { search } => {
                Task::ready(self.files(&search, cx).unwrap_or_else(Response::Error))
            }
            Query::Document {
                path,
                known_version,
            } => self.document(path, known_version, cx),
            _ => Task::ready(Response::Error(Problem::Invalid)),
        }
    }

    pub fn edit(
        &mut self,
        id: Uuid,
        path: String,
        version: String,
        text: String,
        rights: Rights,
        cx: &mut Context<Self>,
    ) -> Task<Progress> {
        if !rights.edit {
            return Task::ready(failed(Problem::Denied));
        }
        if self.conflicts.contains_key(&id) || self.terminals.contains_key(&id) {
            return Task::ready(failed(Problem::IdConflict));
        }
        self.apply_edit(id, path, version, text, cx)
    }

    pub fn conflict(&self, id: Uuid) -> Option<&Conflict> {
        self.conflicts.get(&id)
    }

    pub fn start_terminal(
        &mut self,
        id: Uuid,
        command: String,
        rights: Rights,
        approved_locally: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), Problem> {
        if !rights.terminal || !approved_locally {
            return Err(Problem::Denied);
        }
        if self.terminals.contains_key(&id) || self.conflicts.contains_key(&id) {
            return Err(Problem::IdConflict);
        }
        if command.trim().is_empty() || command.contains('\0') {
            return Err(Problem::Invalid);
        }
        self.require_trust(cx)?;
        let (_, root) = self.folders.first().ok_or(Problem::Denied)?;
        self.launch_terminal(id, command, root.clone(), cx)
    }

    pub fn start_worktree_terminal(
        &mut self,
        id: Uuid,
        command: String,
        root: Arc<Path>,
        rights: Rights,
        cx: &mut Context<Self>,
    ) -> Result<(), Problem> {
        if !rights.agent
            || !rights.edit
            || !rights.terminal
            || !root.is_absolute()
            || command.trim().is_empty()
            || command.contains('\0')
            || self.terminals.contains_key(&id)
            || self.conflicts.contains_key(&id)
        {
            return Err(Problem::Denied);
        }
        self.require_trust(cx)?;
        self.launch_terminal(id, command, root, cx)
    }

    pub fn terminal(&self, id: Uuid) -> Option<Entity<Terminal>> {
        self.terminals.get(&id)?.terminal.clone()
    }

    pub fn terminal_progress(&self, id: Uuid, cx: &App) -> Option<Progress> {
        Some(self.terminals.get(&id)?.progress(cx))
    }

    pub fn release_finished(&mut self, id: Uuid) {
        if self.terminals.get(&id).is_some_and(TerminalTask::finished) {
            self.terminals.remove(&id);
        }
        self.conflicts.remove(&id);
    }

    pub fn stop_terminal(&mut self, id: Uuid, cx: &mut Context<Self>) -> Result<(), Problem> {
        self.terminals
            .get_mut(&id)
            .ok_or(Problem::Invalid)?
            .stop(cx);
        Ok(())
    }

    pub fn wait_terminal(&self, id: Uuid, cx: &App) -> Task<Progress> {
        let Some(task) = self.terminals.get(&id) else {
            return Task::ready(failed(Problem::Invalid));
        };
        let completion = task.completion.clone();
        cx.spawn(async move |_| completion.await)
    }

    fn folders<'a>(
        project: &'a Project,
        cx: &'a App,
    ) -> impl Iterator<Item = (WorktreeId, Arc<Path>)> + 'a {
        project.visible_worktrees(cx).filter_map(|tree| {
            let tree = tree.read(cx);
            (tree.is_local() && !tree.is_single_file()).then(|| (tree.id(), tree.abs_path()))
        })
    }

    pub fn check_project(&self, cx: &App) -> Result<(), Problem> {
        let project = self.project.read(cx);
        if !project.is_local()
            || project.is_disconnected(cx)
            || Self::folders(project, cx).ne(self.folders.iter().cloned())
        {
            return Err(Problem::Denied);
        }
        Ok(())
    }

    pub fn require_trust(&self, cx: &mut App) -> Result<(), Problem> {
        self.check_project(cx)?;
        let project = self.project.read(cx);
        if project.is_read_only(cx) {
            return Err(Problem::Denied);
        }
        let store = project.worktree_store();
        let trust = TrustedWorktrees::try_get_global(cx).ok_or(Problem::Denied)?;
        let trusted = trust.update(cx, |trust, cx| {
            self.folders
                .iter()
                .all(|(id, _)| trust.require_trust(&store, *id, cx))
        });
        if !trusted {
            return Err(Problem::Denied);
        }
        Ok(())
    }
}

fn failed(problem: Problem) -> Progress {
    Progress::new(Phase::Failed, problem.message())
}
