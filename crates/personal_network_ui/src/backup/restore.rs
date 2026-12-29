use super::{Controller, Event, Preferences, recovery, sources};
use anyhow::{Context as _, Result, ensure};
use gpui::{AppContext as _, Context};
use personal_backup::{
    BackupPlan, Difference, Inventory, RecoveryCode, stage_reviewed_restore, verify,
};
use std::path::PathBuf;
use util::ResultExt as _;
use zeroize::Zeroizing;

pub(super) struct Review {
    path: PathBuf,
    inventory: Inventory,
}

fn difference_label(difference: Difference) -> &'static str {
    match difference {
        Difference::OnlyHere => "Only on this computer",
        Difference::OnlyThere => "Backup only",
        Difference::Conflict => "Different contents",
    }
}

fn file_label(path: &str, projects: &std::collections::BTreeMap<&str, &str>) -> String {
    if let Some(relative) = path.strip_prefix("projects/")
        && let Some((id, file)) = relative.split_once('/')
        && let Some(name) = projects.get(id)
    {
        return format!("{name}/{file}");
    }
    path.to_owned()
}

fn project_names<'a>(
    inventories: impl IntoIterator<Item = &'a Inventory>,
) -> std::collections::BTreeMap<&'a str, &'a str> {
    inventories
        .into_iter()
        .flat_map(|inventory| inventory.projects.iter())
        .filter_map(|(name, prefix)| Some((prefix.strip_prefix("projects/")?, name.as_str())))
        .collect()
}

fn compare(inventory: &Inventory, current: Result<BackupPlan>) -> Vec<String> {
    let mut lines = vec![format!(
        "Verified {} files, {} threads and {} drafts.",
        inventory.files.len(),
        inventory.threads.len(),
        inventory.drafts.len()
    )];
    match current.and_then(|plan| plan.inventory()) {
        Ok(local) => {
            let names = project_names([&local, inventory]);
            let diff = local.differences(inventory);
            lines.push(format!(
                "{} file differences and {} thread differences.",
                diff.files.len(),
                diff.threads.len()
            ));
            for (name, difference) in diff.files {
                lines.push(format!(
                    "{} · {}",
                    difference_label(difference),
                    file_label(&name, &names)
                ));
            }
            for (name, difference) in diff.threads {
                lines.push(format!(
                    "Thread · {} · {name}",
                    difference_label(difference)
                ));
            }
        }
        Err(error) => {
            lines.push(format!(
                "Local comparison unavailable. {error} Only a new folder can be used."
            ));
            let names = project_names([inventory]);
            lines.extend(
                inventory
                    .files
                    .keys()
                    .map(|name| format!("Backup · {}", file_label(name, &names))),
            );
        }
    }
    lines
}

pub(super) fn restore_or_preview(
    archive: PathBuf,
    code: RecoveryCode,
    target: Option<PathBuf>,
    reviewed: Option<Review>,
    current: Option<Result<BackupPlan>>,
) -> Result<(Vec<String>, Option<Review>)> {
    if let Some(target) = target {
        let reviewed = reviewed
            .filter(|review| review.path == archive)
            .context("Verify this archive and review the differences first.")?;
        ensure!(
            target.is_absolute() && !target.try_exists()?,
            "Choose a new, empty restore path."
        );
        let staged = stage_reviewed_restore(&archive, &code, &target, &reviewed.inventory)?;
        let message = format!(
            "Restored to {}. Check the files before using them. Access stays closed.",
            staged.directory.display()
        );
        let mut lines = vec![message];
        for (name, folder) in &staged.inventory.projects {
            lines.push(format!("{name} · {folder}"));
        }
        Ok((lines, None))
    } else {
        let inventory = verify(&archive, &code)?;
        let lines = compare(&inventory, current.context("Missing inventory")?);
        Ok((
            lines,
            Some(Review {
                path: archive,
                inventory,
            }),
        ))
    }
}

impl Controller {
    pub(crate) fn preview_restore(
        &mut self,
        archive: PathBuf,
        code: Zeroizing<String>,
        target: Option<PathBuf>,
        preferences: &Preferences,
        cx: &mut Context<Self>,
    ) {
        if self.backups.running || self.busy {
            return;
        }
        if self.hosting.is_some() || self.desktop.connection.is_some() {
            return self.fail(
                "Stop sharing and disconnect before preparing a restore.",
                cx,
            );
        }
        let reviewed = self.backups.review.take();
        self.backups.running = true;
        self.backups.preview.clear();
        self.error = None;
        let current = target.is_none().then(|| sources(preferences, cx));
        cx.notify();
        cx.spawn(async move |this, cx| {
            let operation = async {
                ensure!(archive.is_absolute(), "Choose an archive file.");
                let code = if code.is_empty() {
                    recovery(cx, false).await?
                } else {
                    RecoveryCode::parse(&code)?
                };
                cx.background_spawn(async move {
                    restore_or_preview(archive, code, target, reviewed, current)
                })
                .await
            }
            .await;
            this.update(cx, |state, cx| {
                state.backups.running = false;
                match operation {
                    Ok((lines, review)) => {
                        state.backups.preview = lines;
                        state.backups.review = review;
                    }
                    Err(error) => {
                        state
                            .journal()
                            .and_then(|journal| journal.record(Event::Backup, None, None))
                            .log_err();
                        state.fail(format!("Recovery failed. {error:#}"), cx);
                    }
                }
                cx.notify();
            })
            .log_err();
        })
        .detach();
    }
}
