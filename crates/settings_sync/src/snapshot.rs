//! The file that each PC writes in the notes repository. A PC never writes the
//! file of another PC, so two PCs that share at the same time cannot conflict.

use std::{fs, io::ErrorKind, path::Path};

use anyhow::{Context as _, Result, bail};
use second_brain::{SHARED_SETTINGS_DIR, ScanOptions, scan_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::preferences::sanitize;

/// Raise this when the list of shared settings shrinks. A PC takes a missing
/// setting as removed, so an older Zed must not read such a file.
const FORMAT: u32 = 1;
const MAX_SNAPSHOT_BYTES: u64 = 8 * 1024 * 1024;

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Snapshot {
    format: u32,
    /// One higher than the newest one this PC knew, so clocks do not matter
    /// unless both PCs shared without seeing each other.
    revision: u64,
    pub(crate) shared_at: String,
    pub(crate) device: String,
    pub(crate) preferences: Value,
}

impl Snapshot {
    pub(crate) fn newest(repository: &Path) -> Result<Option<Self>> {
        let entries = match fs::read_dir(repository.join(SHARED_SETTINGS_DIR)) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("could not read the shared settings"),
        };
        let mut newest: Option<Self> = None;
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !entry.file_type()?.is_file()
                || path.extension().is_none_or(|extension| extension != "json")
                || entry.metadata()?.len() > MAX_SNAPSHOT_BYTES
            {
                continue;
            }
            let snapshot = match serde_json::from_slice::<Self>(&fs::read(&path)?) {
                Ok(snapshot) if snapshot.format == FORMAT => snapshot,
                Ok(_) => bail!("Another PC uses a newer Zed. Update Zed on this PC first."),
                Err(error) => {
                    log::warn!("Skipped shared settings {}: {error}", path.display());
                    continue;
                }
            };
            if newest.as_ref().is_none_or(|newest| {
                (snapshot.revision, &snapshot.shared_at, &snapshot.device)
                    > (newest.revision, &newest.shared_at, &newest.device)
            }) {
                newest = Some(snapshot);
            }
        }
        Ok(newest.map(|mut snapshot| {
            snapshot.preferences = sanitize(&snapshot.preferences);
            snapshot
        }))
    }

    pub(crate) fn publish(
        repository: &Path,
        device: &str,
        preferences: &Value,
        previous: Option<&Self>,
    ) -> Result<()> {
        let snapshot = Self {
            format: FORMAT,
            revision: previous.map_or(1, |previous| previous.revision.saturating_add(1)),
            shared_at: chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string(),
            device: device.to_string(),
            preferences: sanitize(preferences),
        };
        let text = serde_json::to_string_pretty(&snapshot)?;
        let findings = scan_text(
            &text,
            ScanOptions {
                allow_inline_override: false,
            },
        );
        if let Some(finding) = findings.first() {
            // Only the name: the value must not end up on screen or in a log.
            let name = text
                .lines()
                .nth(finding.line.saturating_sub(1))
                .and_then(|line| line.split_once("\":"))
                .map_or("a value", |(name, _)| name.trim().trim_start_matches('"'));
            bail!(
                "Nothing was shared, because {name} looks like a password or key. \
                 Remove it from your settings and try again."
            );
        }
        let path = repository
            .join(SHARED_SETTINGS_DIR)
            .join(format!("{device}.json"));
        second_brain::storage::atomic_write_file(&path, text.as_bytes())?;
        Ok(())
    }
}
