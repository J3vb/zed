use anyhow::{Context as _, Result, ensure};
use std::path::Path;

use super::{Reader, RecoveryCode};
use crate::{Inventory, StagedRestore, snapshot};

pub fn stage_reviewed_restore(
    path: &Path,
    code: &RecoveryCode,
    new_directory: &Path,
    reviewed: &Inventory,
) -> Result<StagedRestore> {
    let reader = Reader::start(path, code, true)?;
    ensure!(
        &reader.manifest.inventory == reviewed,
        "This archive changed since preview. Verify and compare it again."
    );
    stage(reader, new_directory)
}

pub fn stage_restore(
    path: &Path,
    code: &RecoveryCode,
    new_directory: &Path,
) -> Result<StagedRestore> {
    stage(Reader::start(path, code, true)?, new_directory)
}

fn stage(mut reader: Reader, new_directory: &Path) -> Result<StagedRestore> {
    let parent = new_directory
        .parent()
        .context("Choose a new staging folder")?;
    let name = new_directory
        .file_name()
        .context("Choose a new staging folder")?;
    let parent = dunce::canonicalize(parent)?;
    let staging = snapshot::private_directory()
        .prefix(name)
        .rand_bytes(0)
        .tempdir_in(parent)
        .context("Choose a new staging folder that does not exist yet")?;
    if let Err(error) = reader.payload(Some(staging.path())) {
        staging.close().with_context(|| {
            format!("Could not clean up incomplete staged restore after {error:#}")
        })?;
        return Err(error);
    }
    let inventory = reader.manifest.inventory;
    let notes_root = staging.path().join("second_brain");
    let agent_writes = if inventory.files.contains_key("state/agent_writes.json") {
        Some(
            staging
                .path()
                .join("state")
                .join(crate::agent_writes_name(&notes_root)?),
        )
    } else {
        None
    };
    let notes_root = notes_root.try_exists()?.then_some(notes_root);
    Ok(StagedRestore {
        directory: staging.keep(),
        inventory,
        notes_root,
        agent_writes,
    })
}
