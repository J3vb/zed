use super::{NativeAgent, SkillsState, global_skills_are_remote};
use agent_skills::{
    ProjectSkillGroup, Skill, SkillIndex, SkillLoadError, SkillLoadWarning, SkillSource,
    global_skills_dir,
};
use collections::HashMap;
use fs::Fs;
use gpui::{App, AsyncApp, Context, EntityId, SharedString, WeakEntity};
use std::path::PathBuf;
use std::sync::Arc;
use util::ResultExt;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SkillLoadingIssueKind {
    LoadFailed,
    DescriptionTooLong,
    CatalogBudgetExceeded,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SkillLoadingIssue {
    pub project_id: EntityId,
    pub path: PathBuf,
    pub message: SharedString,
    pub kind: SkillLoadingIssueKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct SkillLoadingIssueData {
    pub(super) path: PathBuf,
    pub(super) message: String,
    pub(super) kind: SkillLoadingIssueKind,
}

impl SkillLoadingIssueData {
    pub(super) fn from_load_error(error: SkillLoadError) -> Self {
        Self {
            path: error.path,
            message: error.message,
            kind: SkillLoadingIssueKind::LoadFailed,
        }
    }

    pub(super) fn from_load_warning(skill: &Skill, warning: &SkillLoadWarning) -> Self {
        let kind = match warning {
            SkillLoadWarning::DescriptionTooLong { .. } => {
                SkillLoadingIssueKind::DescriptionTooLong
            }
        };
        Self {
            path: skill.skill_file_path.clone(),
            message: warning.message(),
            kind,
        }
    }

    pub(super) fn catalog_budget_exceeded(path: PathBuf, message: String) -> Self {
        Self {
            path,
            message,
            kind: SkillLoadingIssueKind::CatalogBudgetExceeded,
        }
    }
}

/// Emitted whenever the set of skill loading issues for a project changes.
/// The `issues` field is the full replacement list; subscribers should treat
/// it as a snapshot rather than appending. An empty `issues` list means all
/// previously-reported issues have been resolved.
#[derive(Clone, Debug)]
pub struct SkillLoadingIssuesUpdated {
    pub project_id: EntityId,
    pub issues: Vec<SkillLoadingIssue>,
}

#[derive(Clone, Debug)]
pub struct NativeAvailableSkill {
    pub name: String,
    pub description: String,
    pub source: SharedString,
    pub skill_file_path: PathBuf,
    pub warning: Option<SharedString>,
}

impl From<&Skill> for NativeAvailableSkill {
    fn from(skill: &Skill) -> Self {
        Self {
            name: skill.name.clone(),
            description: skill.description.clone(),
            source: skill.source.display_label().to_string().into(),
            skill_file_path: skill.skill_file_path.clone(),
            warning: skill
                .load_warnings
                .first()
                .map(|warning| warning.message().into()),
        }
    }
}

impl NativeAgent {
    /// Kicks off a one-time scan of the global skills directory if one
    /// isn't already in progress and a watch isn't already active.
    ///
    /// Idempotent and cheap: returns immediately if a scan or watch is
    /// already running. The expected callers are user-interaction events
    /// from the agent panel (input focus, slash autocomplete, conversation
    /// submit); firing this from any of them is equivalent and safe to
    /// repeat.
    ///
    /// The scan itself runs detached on the foreground executor. If
    /// `~/.agents/skills/` exists it transitions state to
    /// [`SkillsState::Watching`] and starts a recursive watch;
    /// otherwise it transitions back to [`SkillsState::Idle`] so the
    /// next trigger retries (covering the case where the user creates
    /// the directory after the first scan).
    pub fn ensure_skills_scan_started(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.skills_state, SkillsState::Idle) {
            return;
        }
        self.skills_state = SkillsState::Scanning;
        let fs = self.fs.clone();
        cx.spawn(async move |this, cx| Self::run_skills_scan(this, fs, cx).await)
            .detach();
    }

    /// Remote projects get their global skills from the remote server instead.
    fn refresh_projects_with_local_global_skills(&mut self, cx: &App) {
        for state in self.projects.values_mut() {
            if !global_skills_are_remote(state.project.read(cx)) {
                state.project_context_needs_refresh.send(()).ok();
            }
        }
    }

    async fn run_skills_scan(this: WeakEntity<Self>, fs: Arc<dyn Fs>, cx: &mut AsyncApp) {
        let skills_dir = global_skills_dir();
        if !fs.is_dir(&skills_dir).await {
            // Skills directory doesn't exist; revert state so the next
            // user trigger retries.
            this.update(cx, |this, _cx| {
                this.skills_state = SkillsState::Idle;
            })
            .log_err();
            return;
        }

        // Skills directory exists. Start a watch and trigger a refresh
        // of every project's context so the freshly-discovered skills
        // get loaded.
        this.update(cx, |this, cx| {
            cx.spawn({
                let fs = fs.clone();
                let skills_dir = skills_dir.clone();
                async move |this, cx| Self::run_skills_watch(this, fs, skills_dir, cx).await
            })
            .detach();
            this.skills_state = SkillsState::Watching;
            this.refresh_projects_with_local_global_skills(cx);
        })
        .log_err();
    }

    async fn run_skills_watch(
        this: WeakEntity<Self>,
        fs: Arc<dyn Fs>,
        skills_dir: PathBuf,
        cx: &mut AsyncApp,
    ) {
        let watched_root_removed = agent_skills::watch_skills_dir(fs, skills_dir, || {
            this.update(cx, |this, cx| {
                this.refresh_projects_with_local_global_skills(cx);
            })
            .is_ok()
        })
        .await;
        if watched_root_removed {
            // Drop back to Idle so the next user trigger retries the scan
            // and rediscovers the directory if it's recreated.
            this.update(cx, |this, _cx| {
                this.skills_state = SkillsState::Idle;
            })
            .ok();
        }
    }

    pub(super) fn publish_skill_index(&self, cx: &mut Context<Self>) {
        let mut global_skills = Vec::new();
        let mut remote_global_skills = HashMap::default();
        let mut project_groups: Vec<ProjectSkillGroup> = Vec::new();
        let mut seen_global = false;
        let mut has_local_project = false;

        for (project_id, state) in &self.projects {
            let mut project_remote_global_skills =
                global_skills_are_remote(state.project.read(cx)).then(Vec::new);
            has_local_project |= project_remote_global_skills.is_none();
            for skill in state.skills.iter() {
                match &skill.source {
                    SkillSource::BuiltIn => {}
                    SkillSource::Global => match &mut project_remote_global_skills {
                        Some(remote_skills) => remote_skills.push(skill.clone()),
                        None => {
                            if !seen_global {
                                global_skills.push(skill.clone());
                            }
                        }
                    },
                    SkillSource::ProjectLocal {
                        worktree_id,
                        worktree_root_name,
                    } => {
                        if let Some(group) = project_groups
                            .iter_mut()
                            .find(|g| g.worktree_id == *worktree_id)
                        {
                            group.skills.push(skill.clone());
                        } else {
                            project_groups.push(ProjectSkillGroup {
                                worktree_id: *worktree_id,
                                worktree_root_name: SharedString::from(worktree_root_name.clone()),
                                skills: vec![skill.clone()],
                            });
                        }
                    }
                }
            }
            if !global_skills.is_empty() {
                seen_global = true;
            }
            if let Some(remote_skills) = project_remote_global_skills {
                remote_global_skills.insert(*project_id, remote_skills);
            }
        }

        let index = cx.default_global::<SkillIndex>();
        // Each workspace has its own agent, so one with only remote projects
        // leaves this machine's global skills to the others.
        if has_local_project || self.projects.is_empty() {
            index.global_skills = global_skills;
        }
        index.remote_global_skills.extend(remote_global_skills);
        index.project_skills = project_groups;
    }
}
