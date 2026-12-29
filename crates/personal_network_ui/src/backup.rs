mod restore;
#[cfg(test)]
mod tests;

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use anyhow::{Context as _, Result, ensure};
use gpui::{App, AppContext as _, AsyncApp, Context, Task};
use personal_backup::{BackupPlan, BackupPoint, BackupReason, RecoveryCode, Source};
use personal_network::Event;
use second_brain_ui::SecondBrainStore;
use util::ResultExt as _;
use zeroize::Zeroizing;

use crate::{BACKUP_KEY, Controller, Preferences, open_projects, read_secret, write_secret};

#[derive(Default)]
pub(super) struct Backups {
    pub running: bool,
    pub message: String,
    pub last: Option<BackupPoint>,
    pub used: u64,
    pub preview: Vec<String>,
    review: Option<restore::Review>,
    next_check: Option<Instant>,
    timer: Option<Task<()>>,
}

pub(super) struct SavedBackup {
    primary: (BackupPoint, u64),
    replica: Result<()>,
}

impl Backups {
    pub fn record(&mut self, saved: SavedBackup) -> Result<()> {
        self.verified(saved.primary);
        if let Err(error) = saved.replica {
            self.next_check = Some(Instant::now() + Duration::from_secs(300));
            return Err(error)
                .context("The primary backup was verified. Check the second destination.");
        }
        Ok(())
    }

    pub fn verified(&mut self, (point, used): (BackupPoint, u64)) {
        self.used = used;
        self.message = format!(
            "Verified {} files. Store your recovery code separately.",
            point.files
        );
        let now = personal_network::timestamp();
        let wait = if personal_backup::is_due(Some(point.created_at), now) {
            // An unchanged snapshot can be older than an hour. Avoid rescanning it every minute.
            3600
        } else {
            point.created_at.saturating_add(3600).saturating_sub(now)
        };
        self.next_check = Some(Instant::now() + Duration::from_secs(wait));
        self.last = Some(point);
    }

    pub fn reviewed(&self) -> bool {
        self.review.is_some()
    }

    fn due(&self, now: Instant) -> bool {
        !self.running && self.next_check.is_none_or(|next| now >= next)
    }
}

pub(super) fn plan(preferences: &Preferences, cx: &App) -> Result<BackupPlan> {
    ensure!(
        preferences.backup.is_absolute(),
        "Choose an existing backup folder outside your project."
    );
    sources(preferences, cx)
}

pub(super) fn comparison_name(preferences: &Preferences, root: &Path) -> String {
    preferences
        .comparison_names
        .get(root)
        .cloned()
        .unwrap_or_else(|| {
            root.file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned()
        })
}

fn project_sources(preferences: &Preferences, roots: BTreeSet<PathBuf>) -> Result<Vec<Source>> {
    let mut names = BTreeSet::new();
    let mut projects = Vec::new();
    for root in roots {
        let name = comparison_name(preferences, &root).trim().to_owned();
        ensure!(
            !name.is_empty()
                && name.len() <= 255
                && !name.contains(['/', '\\'])
                && !name.chars().any(char::is_control),
            "Use a short comparison name without path separators for each project folder."
        );
        ensure!(
            names.insert(name.to_lowercase()),
            "Give each project folder a unique comparison name in Backups."
        );
        if root.join(".git").is_file() {
            let git = preferences
                .git_directories
                .get(&root)
                .context("Select the shared Git directory for each linked worktree.")?;
            projects.push(Source::LinkedProject {
                id: name,
                root,
                common_git_dir: git.clone(),
            });
        } else {
            projects.push(Source::project(name, root));
        }
    }
    Ok(projects)
}

fn sources(preferences: &Preferences, cx: &App) -> Result<BackupPlan> {
    let mut plan = BackupPlan::new(preferences.backup.clone());
    let available = open_projects(cx);
    let mut roots = BTreeSet::new();
    for id in preferences
        .shares
        .keys()
        .chain(&preferences.backup_projects)
    {
        let local = available
            .get(id)
            .context("Open the selected projects to include them in the backup.")?;
        roots.extend(local.roots.iter().cloned());
    }
    plan.sources = project_sources(preferences, roots)?;
    let threads = paths::data_dir().join("threads/threads.db");
    if threads.try_exists()? {
        plan.sources.push(Source::Threads(threads));
    }
    let workspaces = db::db_path(paths::database_dir(), *db::RELEASE_CHANNEL);
    if workspaces.try_exists()? {
        plan.sources.push(Source::Workspaces(workspaces));
    }
    if let Some(root) = SecondBrainStore::global(cx).read(cx).folder() {
        let writes = second_brain::agent_writes_path(&paths::data_dir().join("second_brain"), root);
        let agent_writes = writes.try_exists()?.then_some(writes);
        plan.sources.push(Source::SecondBrain {
            root: root.to_path_buf(),
            agent_writes,
        });
    }
    Ok(plan)
}

pub(super) async fn recovery(cx: &AsyncApp, create: bool) -> Result<RecoveryCode> {
    if let Some(bytes) = read_secret(BACKUP_KEY, cx).await? {
        return RecoveryCode::parse(std::str::from_utf8(&bytes)?);
    }
    ensure!(
        create,
        "Make an encrypted backup first, or enter the recovery code kept separately from the laptop."
    );
    let code = RecoveryCode::generate()?;
    write_secret(BACKUP_KEY, Zeroizing::new(code.expose().into_bytes()), cx).await?;
    Ok(code)
}

pub(super) async fn save(
    plan: BackupPlan,
    second: PathBuf,
    reason: BackupReason,
    cx: &AsyncApp,
) -> Result<SavedBackup> {
    let code = recovery(cx, true).await?;
    cx.background_spawn(async move {
        let created = if reason == BackupReason::Hourly {
            plan.run_if_due(&code)?
        } else {
            Some(plan.create(&code, reason)?)
        };
        let index = plan.index(&code)?;
        let latest = created
            .or_else(|| index.points.into_iter().next())
            .context("No valid backup found")?;
        let replica = if second.as_os_str().is_empty() {
            Ok(())
        } else {
            plan.replicate(&latest, &code, &second)
        };
        Ok(SavedBackup {
            primary: (latest, index.bytes),
            replica,
        })
    })
    .await
}

impl Controller {
    pub(super) fn update_backup_timer(&mut self, cx: &mut Context<Self>) {
        if self.preferences.mode != crate::Mode::Server
            || self.preferences.pause_hourly_backups
            || self.preferences.backup.as_os_str().is_empty()
        {
            self.backups.timer = None;
            return;
        }
        if self.backups.timer.is_some() {
            return;
        }
        // The server can be stopped while the laptop and its project windows stay open.
        self.backups.timer = Some(cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_secs(30))
                    .await;
                if this
                    .update(cx, |state, cx| {
                        if !state.busy && state.backups.due(Instant::now()) {
                            state.run_backup(true, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    pub(super) fn run_backup(&mut self, scheduled: bool, cx: &mut Context<Self>) {
        if self.busy || self.backups.running {
            return;
        }
        self.backups.next_check = Some(Instant::now() + Duration::from_secs(300));
        let plan = match plan(&self.preferences, cx) {
            Ok(plan) => plan,
            Err(error) => return self.fail(error, cx),
        };
        let second = self.preferences.second_destination.clone();
        let reason = if scheduled {
            BackupReason::Hourly
        } else {
            BackupReason::Manual
        };
        self.backups.running = true;
        self.backups.message = "Checking the backup…".into();
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = save(plan, second, reason, cx).await;
            this.update(cx, |state, cx| {
                state.backups.running = false;
                if let Err(error) = result.and_then(|saved| state.backups.record(saved)) {
                    state.backups.message = format!("Backup failed. {error:#}");
                    state
                        .journal()
                        .and_then(|journal| journal.record(Event::Backup, None, None))
                        .log_err();
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}
